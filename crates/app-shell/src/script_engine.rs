//! Pure-Rust Lightweight JavaScript Engine for SwiftPin / PixPin Scripting & CLI (`-r` / `-f`).
//!
//! Zero heavy V8/QuickJS runtime bloat (`< 100 KB` compiled code, zero idle RAM).
//! Implements a complete ES-subset lexer, recursive-descent parser, and lexical-closure
//! tree-walk evaluator with persistent global environment across invocations, plus full
//! `PixConst.*`, `ShotAction.*`, `pixpin.*`, and `swiftpin.*` API bindings dispatching to
//! [`crate::ui_contract::ScriptHost`].

use crate::ui_contract::{ScriptError, ScriptHost, ScriptValue};
use chrono::{Datelike, Local, TimeZone, Timelike, Utc};
use core_types::{PhysicalRect, ShotAction, SpecialRect};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Safety budget per `eval()` invocation so accidental infinite loops fail cleanly instead of hanging.
const DEFAULT_MAX_STEPS: usize = 500_000;
const MAX_CALL_DEPTH: usize = 128;

// ============================================================================
// Public Engine API
// ============================================================================

/// Persistent lightweight JavaScript engine reused across calls (matching PixPin semantics).
pub struct ScriptEngine {
    global_env: EnvRef,
    console_logs: Vec<String>,
    max_steps: usize,
}

impl Default for ScriptEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl ScriptEngine {
    /// Creates a new `ScriptEngine` pre-populated with standard JS built-ins (`Math`, `Date`,
    /// `JSON`, `Object`, `Array`, `Number`, `String`, `Boolean`, `parseInt`, `parseFloat`,
    /// `console`), `PixConst.*`, `ShotAction.*`, and both `pixpin.*` & `swiftpin.*` globals.
    pub fn new() -> Self {
        let global_env = EnvFrame::new_global();
        install_globals(&global_env);
        Self {
            global_env,
            console_logs: Vec::new(),
            max_steps: DEFAULT_MAX_STEPS,
        }
    }

    /// Override the per-evaluation execution step budget (useful for tests or heavy batch scripts).
    pub fn set_max_steps(&mut self, max_steps: usize) {
        self.max_steps = max_steps.max(100);
    }

    /// Returns buffered `console.log` / `console.warn` / `console.error` messages.
    pub fn console_logs(&self) -> &[String] {
        &self.console_logs
    }

    /// Clears buffered console output.
    pub fn clear_console_logs(&mut self) {
        self.console_logs.clear();
    }

    /// Evaluate inline JavaScript source code in the persistent engine environment.
    pub fn eval(
        &mut self,
        code: &str,
        host: &mut dyn ScriptHost,
    ) -> Result<ScriptValue, ScriptError> {
        let tokens = tokenize(code)?;
        let program = Parser::new(tokens).parse_program()?;
        let mut ctx = EvalCtx {
            host,
            console_logs: &mut self.console_logs,
            steps: 0,
            max_steps: self.max_steps,
            depth: 0,
            rng_state: 0x9E37_79B9_7F4A_7C15 ^ (Utc::now().timestamp_nanos_opt().unwrap_or(1) as u64),
        };

        // Hoist top-level function declarations before running statements.
        hoist_functions(&program, &self.global_env);

        let mut last = JsVal::Undefined;
        for stmt in &program {
            match ctx.eval_stmt(stmt, &self.global_env)? {
                Flow::Normal(v) => last = v,
                Flow::Return(v) => {
                    last = v;
                    break;
                }
                Flow::Break => {
                    return Err(ScriptError::Syntax("illegal 'break' outside loop or switch".into()));
                }
                Flow::Continue => {
                    return Err(ScriptError::Syntax("illegal 'continue' outside loop".into()));
                }
                Flow::Throw(err_val) => {
                    return Err(ScriptError::Runtime(format!(
                        "Uncaught {}",
                        err_val.to_js_string()
                    )));
                }
            }
        }
        Ok(last.to_script_value(0))
    }

    /// Read a UTF-8 `.js` file (stripping optional UTF-8 BOM) and evaluate it.
    pub fn eval_file(
        &mut self,
        path: &Path,
        host: &mut dyn ScriptHost,
    ) -> Result<ScriptValue, ScriptError> {
        let raw = std::fs::read_to_string(path)?;
        let code = raw.strip_prefix('\u{FEFF}').unwrap_or(&raw);
        self.eval(code, host)
    }
}

// ============================================================================
// Runtime Values & Lexical Environment
// ============================================================================

type EnvRef = Rc<RefCell<EnvFrame>>;

#[derive(Debug, Clone)]
struct Binding {
    value: JsVal,
    is_const: bool,
}

#[derive(Debug)]
struct EnvFrame {
    bindings: HashMap<String, Binding>,
    parent: Option<EnvRef>,
    is_function_scope: bool,
}

impl EnvFrame {
    fn new_global() -> EnvRef {
        Rc::new(RefCell::new(Self {
            bindings: HashMap::new(),
            parent: None,
            is_function_scope: true,
        }))
    }

    fn new_child(parent: &EnvRef, is_function_scope: bool) -> EnvRef {
        Rc::new(RefCell::new(Self {
            bindings: HashMap::new(),
            parent: Some(Rc::clone(parent)),
            is_function_scope,
        }))
    }

    fn define_let(env: &EnvRef, name: &str, value: JsVal) {
        env.borrow_mut().bindings.insert(
            name.to_string(),
            Binding {
                value,
                is_const: false,
            },
        );
    }

    fn define_const(env: &EnvRef, name: &str, value: JsVal) {
        env.borrow_mut().bindings.insert(
            name.to_string(),
            Binding {
                value,
                is_const: true,
            },
        );
    }

    fn define_var(env: &EnvRef, name: &str, value: JsVal) {
        let mut cur = Rc::clone(env);
        loop {
            let is_fn = cur.borrow().is_function_scope;
            let parent = cur.borrow().parent.clone();
            if is_fn || parent.is_none() {
                cur.borrow_mut().bindings.insert(
                    name.to_string(),
                    Binding {
                        value,
                        is_const: false,
                    },
                );
                return;
            }
            cur = parent.unwrap();
        }
    }

    fn get(env: &EnvRef, name: &str) -> Option<JsVal> {
        let mut cur = Some(Rc::clone(env));
        while let Some(frame) = cur {
            if let Some(b) = frame.borrow().bindings.get(name) {
                return Some(b.value.clone());
            }
            cur = frame.borrow().parent.clone();
        }
        None
    }

    fn set(env: &EnvRef, name: &str, value: JsVal) -> Result<(), ScriptError> {
        let mut cur = Rc::clone(env);
        loop {
            {
                let mut borrow = cur.borrow_mut();
                if let Some(b) = borrow.bindings.get_mut(name) {
                    if b.is_const {
                        return Err(ScriptError::TypeError(format!(
                            "Assignment to constant variable '{name}'"
                        )));
                    }
                    b.value = value;
                    return Ok(());
                }
            }
            let parent = cur.borrow().parent.clone();
            if let Some(p) = parent {
                cur = p;
            } else {
                // Non-strict JS: assigning undeclared identifier defines it on global scope.
                cur.borrow_mut().bindings.insert(
                    name.to_string(),
                    Binding {
                        value,
                        is_const: false,
                    },
                );
                return Ok(());
            }
        }
    }
}

#[derive(Clone)]
enum JsVal {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Rect(PhysicalRect),
    Date(i64),
    Array(Rc<RefCell<Vec<JsVal>>>),
    Object(Rc<RefCell<BTreeMap<String, JsVal>>>),
    Function(Rc<JsFunction>),
    NativeFn(NativeFn),
}

impl std::fmt::Debug for JsVal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JsVal::Undefined => write!(f, "Undefined"),
            JsVal::Null => write!(f, "Null"),
            JsVal::Bool(b) => write!(f, "Bool({b})"),
            JsVal::Number(n) => write!(f, "Number({n})"),
            JsVal::String(s) => write!(f, "String({s:?})"),
            JsVal::Rect(r) => write!(f, "Rect({r:?})"),
            JsVal::Date(ms) => write!(f, "Date({ms})"),
            JsVal::Array(a) => write!(f, "Array(len={})", a.borrow().len()),
            JsVal::Object(o) => write!(f, "Object(keys={})", o.borrow().len()),
            JsVal::Function(func) => write!(f, "Function({:?})", func.name),
            JsVal::NativeFn(n) => write!(f, "NativeFn({n:?})"),
        }
    }
}

#[derive(Clone)]
struct JsFunction {
    name: Option<String>,
    params: Vec<Param>,
    body: FnBody,
    env: EnvRef,
}

#[derive(Debug, Clone)]
enum FnBody {
    Block(Vec<Stmt>),
    Expr(Box<Expr>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NativeFn {
    // Global functions
    NumberCtor,
    StringCtor,
    BooleanCtor,
    ParseInt,
    ParseFloat,
    IsNaN,
    IsFinite,
    EncodeUriComponent,
    DecodeUriComponent,
    ErrorCtor,
    // Math
    MathAbs,
    MathFloor,
    MathCeil,
    MathRound,
    MathMin,
    MathMax,
    MathPow,
    MathSqrt,
    MathSin,
    MathCos,
    MathTan,
    MathTrunc,
    MathSign,
    MathLog,
    MathExp,
    MathRandom,
    // Date
    DateNow,
    DateCtor,
    // JSON
    JsonParse,
    JsonStringify,
    // Object / Array statics
    ObjectKeys,
    ObjectValues,
    ObjectEntries,
    ObjectAssign,
    ArrayIsArray,
    // Console
    ConsoleLog,
    ConsoleWarn,
    ConsoleError,
    // PixPin / SwiftPin host API (all 49 methods & aliases)
    PixGenRect,
    PixGenRectUnderCursor,
    PixGetSpRect,
    PixScreenShot,
    PixScreenShotAndEdit,
    PixScreenShotAndCopy,
    PixScreenShotAndPin,
    PixScreenShotAndCopyOcr,
    PixOpenCustomScreenShot,
    PixSetScreenShotRect,
    PixSetScreenShotRectRadius,
    PixSwitchScreenshotMode,
    PixDirectScreenShot,
    PixDirectScreenShotSpRect,
    PixDirectScreenShotAndSaveTo,
    PixDelayScreenShot,
    PixDelayScreenShotWithTips,
    PixLongScreenShot,
    PixOpenLongScreenShot,
    PixGifScreenShot,
    PixOpenGifScreenShot,
    PixGifShotPause,
    PixHasLongShotWidget,
    PixPinFromClipBoard,
    PixPinFromFiles,
    PixPinSelectedFile,
    PixRestoreLastClosedPin,
    PixCloseAllPin,
    PixDestroyAllPin,
    PixHideOrShowAllPin,
    PixIsAllPinHide,
    PixHideOrShowPinsExceptSelected,
    PixSwitchPinGroup,
    PixTrigMousePenetration,
    PixSetAllPinToRoiMode,
    PixUnsetAllPinToRoiMode,
    PixSaveAllPinImageTo,
    PixSaveAllPinImageWithDialog,
    PixTranslateClipboard,
    PixDisableShortcuts,
    PixIsDisableShortcuts,
    PixMoveCursorBy,
    PixToggleWindowTopmostUnderMouse,
    PixOpenConfigurationWindow,
    PixOpenDoc,
    PixRunSystem,
    PixRunSystemSync,
    PixQuit,
}

impl JsVal {
    fn is_truthy(&self) -> bool {
        match self {
            JsVal::Undefined | JsVal::Null => false,
            JsVal::Bool(b) => *b,
            JsVal::Number(n) => *n != 0.0 && !n.is_nan(),
            JsVal::String(s) => !s.is_empty(),
            _ => true,
        }
    }

    fn is_nullish(&self) -> bool {
        matches!(self, JsVal::Undefined | JsVal::Null)
    }

    fn to_number(&self) -> f64 {
        match self {
            JsVal::Undefined => f64::NAN,
            JsVal::Null => 0.0,
            JsVal::Bool(b) => {
                if *b {
                    1.0
                } else {
                    0.0
                }
            }
            JsVal::Number(n) => *n,
            JsVal::Date(ms) => *ms as f64,
            JsVal::String(s) => {
                let t = s.trim();
                if t.is_empty() {
                    0.0
                } else if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
                    i64::from_str_radix(hex, 16)
                        .map(|v| v as f64)
                        .unwrap_or(f64::NAN)
                } else {
                    t.parse::<f64>().unwrap_or(f64::NAN)
                }
            }
            JsVal::Array(arr) => {
                let b = arr.borrow();
                if b.is_empty() {
                    0.0
                } else if b.len() == 1 {
                    b[0].to_number()
                } else {
                    f64::NAN
                }
            }
            _ => f64::NAN,
        }
    }

    fn to_i32(&self) -> i32 {
        let n = self.to_number();
        if n.is_finite() {
            n.round() as i32
        } else {
            0
        }
    }

    fn to_u32(&self) -> u32 {
        let n = self.to_number();
        if n.is_finite() && n > 0.0 {
            n.round() as u32
        } else {
            0
        }
    }

    fn to_js_string(&self) -> String {
        match self {
            JsVal::Undefined => "undefined".into(),
            JsVal::Null => "null".into(),
            JsVal::Bool(b) => b.to_string(),
            JsVal::Number(n) => format_js_number(*n),
            JsVal::String(s) => s.clone(),
            JsVal::Rect(r) => format!("Rect({}, {}, {}, {})", r.x, r.y, r.width, r.height),
            JsVal::Date(ms) => format_date_iso(*ms),
            JsVal::Array(arr) => arr
                .borrow()
                .iter()
                .map(|v| {
                    if v.is_nullish() {
                        String::new()
                    } else {
                        v.to_js_string()
                    }
                })
                .collect::<Vec<_>>()
                .join(","),
            JsVal::Object(obj) => {
                if let Some(msg) = obj.borrow().get("message") {
                    if let Some(name) = obj.borrow().get("name") {
                        return format!("{}: {}", name.to_js_string(), msg.to_js_string());
                    }
                }
                "[object Object]".into()
            }
            JsVal::Function(f) => format!(
                "[Function: {}]",
                f.name.as_deref().unwrap_or("anonymous")
            ),
            JsVal::NativeFn(n) => format!("[NativeFunction: {n:?}]"),
        }
    }

    fn typeof_str(&self) -> &'static str {
        match self {
            JsVal::Undefined => "undefined",
            JsVal::Null => "object",
            JsVal::Bool(_) => "boolean",
            JsVal::Number(_) => "number",
            JsVal::String(_) => "string",
            JsVal::Rect(_) | JsVal::Date(_) | JsVal::Array(_) | JsVal::Object(_) => "object",
            JsVal::Function(_) | JsVal::NativeFn(_) => "function",
        }
    }

    fn strict_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (JsVal::Undefined, JsVal::Undefined) | (JsVal::Null, JsVal::Null) => true,
            (JsVal::Bool(a), JsVal::Bool(b)) => a == b,
            (JsVal::Number(a), JsVal::Number(b)) => a == b,
            (JsVal::String(a), JsVal::String(b)) => a == b,
            (JsVal::Rect(a), JsVal::Rect(b)) => a == b,
            (JsVal::Date(a), JsVal::Date(b)) => a == b,
            (JsVal::Array(a), JsVal::Array(b)) => Rc::ptr_eq(a, b),
            (JsVal::Object(a), JsVal::Object(b)) => Rc::ptr_eq(a, b),
            (JsVal::Function(a), JsVal::Function(b)) => Rc::ptr_eq(a, b),
            (JsVal::NativeFn(a), JsVal::NativeFn(b)) => a == b,
            _ => false,
        }
    }

    fn loose_eq(&self, other: &Self) -> bool {
        if std::mem::discriminant(self) == std::mem::discriminant(other) {
            return self.strict_eq(other);
        }
        match (self, other) {
            (JsVal::Null, JsVal::Undefined) | (JsVal::Undefined, JsVal::Null) => true,
            (JsVal::Number(_), JsVal::String(_))
            | (JsVal::String(_), JsVal::Number(_))
            | (JsVal::Bool(_), _)
            | (_, JsVal::Bool(_)) => self.to_number() == other.to_number(),
            _ => false,
        }
    }

    fn to_script_value(&self, depth: usize) -> ScriptValue {
        if depth > 32 {
            return ScriptValue::String("[MaxDepth]".into());
        }
        match self {
            JsVal::Undefined => ScriptValue::Undefined,
            JsVal::Null => ScriptValue::Null,
            JsVal::Bool(b) => ScriptValue::Bool(*b),
            JsVal::Number(n) => ScriptValue::Number(*n),
            JsVal::String(s) => ScriptValue::String(s.clone()),
            JsVal::Rect(r) => ScriptValue::Rect(*r),
            JsVal::Date(ms) => ScriptValue::Number(*ms as f64),
            JsVal::Array(arr) => ScriptValue::Array(
                arr.borrow()
                    .iter()
                    .map(|v| v.to_script_value(depth + 1))
                    .collect(),
            ),
            JsVal::Object(obj) => ScriptValue::Object(
                obj.borrow()
                    .iter()
                    .map(|(k, v)| (k.clone(), v.to_script_value(depth + 1)))
                    .collect(),
            ),
            JsVal::Function(_) | JsVal::NativeFn(_) => ScriptValue::String(self.to_js_string()),
        }
    }

    fn to_json_value(&self, depth: usize) -> Option<serde_json::Value> {
        if depth > 32 {
            return None;
        }
        match self {
            JsVal::Undefined | JsVal::Function(_) | JsVal::NativeFn(_) => None,
            JsVal::Null => Some(serde_json::Value::Null),
            JsVal::Bool(b) => Some(serde_json::Value::Bool(*b)),
            JsVal::Number(n) => {
                if n.is_finite() {
                    if n.fract() == 0.0 && n.abs() < (i64::MAX as f64) {
                        Some(serde_json::Value::Number((*n as i64).into()))
                    } else {
                        serde_json::Number::from_f64(*n).map(serde_json::Value::Number)
                    }
                } else {
                    Some(serde_json::Value::Null)
                }
            }
            JsVal::String(s) => Some(serde_json::Value::String(s.clone())),
            JsVal::Date(ms) => Some(serde_json::Value::String(format_date_iso(*ms))),
            JsVal::Rect(r) => {
                let mut map = serde_json::Map::new();
                map.insert("x".into(), r.x.into());
                map.insert("y".into(), r.y.into());
                map.insert("width".into(), r.width.into());
                map.insert("height".into(), r.height.into());
                Some(serde_json::Value::Object(map))
            }
            JsVal::Array(arr) => {
                let vals = arr
                    .borrow()
                    .iter()
                    .map(|v| v.to_json_value(depth + 1).unwrap_or(serde_json::Value::Null))
                    .collect();
                Some(serde_json::Value::Array(vals))
            }
            JsVal::Object(obj) => {
                let mut map = serde_json::Map::new();
                for (k, v) in obj.borrow().iter() {
                    if let Some(jv) = v.to_json_value(depth + 1) {
                        map.insert(k.clone(), jv);
                    }
                }
                Some(serde_json::Value::Object(map))
            }
        }
    }

    fn from_json_value(v: serde_json::Value) -> Self {
        match v {
            serde_json::Value::Null => JsVal::Null,
            serde_json::Value::Bool(b) => JsVal::Bool(b),
            serde_json::Value::Number(n) => JsVal::Number(n.as_f64().unwrap_or(f64::NAN)),
            serde_json::Value::String(s) => JsVal::String(s),
            serde_json::Value::Array(arr) => JsVal::Array(Rc::new(RefCell::new(
                arr.into_iter().map(JsVal::from_json_value).collect(),
            ))),
            serde_json::Value::Object(map) => {
                let mut out = BTreeMap::new();
                for (k, val) in map {
                    out.insert(k, JsVal::from_json_value(val));
                }
                JsVal::Object(Rc::new(RefCell::new(out)))
            }
        }
    }
}

fn format_js_number(n: f64) -> String {
    if n.is_nan() {
        "NaN".into()
    } else if n.is_infinite() {
        if n.is_sign_positive() {
            "Infinity".into()
        } else {
            "-Infinity".into()
        }
    } else if n == 0.0 {
        "0".into()
    } else if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

fn format_date_iso(ms: i64) -> String {
    let dt = Utc
        .timestamp_millis_opt(ms)
        .single()
        .unwrap_or_else(Utc::now);
    dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

// ============================================================================
// Global Registration (`PixConst`, `ShotAction`, `pixpin`, `swiftpin`, builtins)
// ============================================================================

fn install_globals(global: &EnvRef) {
    // Primitives & global helpers
    EnvFrame::define_const(global, "NaN", JsVal::Number(f64::NAN));
    EnvFrame::define_const(global, "Infinity", JsVal::Number(f64::INFINITY));
    EnvFrame::define_const(global, "undefined", JsVal::Undefined);
    EnvFrame::define_let(global, "Number", JsVal::NativeFn(NativeFn::NumberCtor));
    EnvFrame::define_let(global, "String", JsVal::NativeFn(NativeFn::StringCtor));
    EnvFrame::define_let(global, "Boolean", JsVal::NativeFn(NativeFn::BooleanCtor));
    EnvFrame::define_let(global, "parseInt", JsVal::NativeFn(NativeFn::ParseInt));
    EnvFrame::define_let(global, "parseFloat", JsVal::NativeFn(NativeFn::ParseFloat));
    EnvFrame::define_let(global, "isNaN", JsVal::NativeFn(NativeFn::IsNaN));
    EnvFrame::define_let(global, "isFinite", JsVal::NativeFn(NativeFn::IsFinite));
    EnvFrame::define_let(
        global,
        "encodeURIComponent",
        JsVal::NativeFn(NativeFn::EncodeUriComponent),
    );
    EnvFrame::define_let(
        global,
        "decodeURIComponent",
        JsVal::NativeFn(NativeFn::DecodeUriComponent),
    );
    EnvFrame::define_let(global, "Error", JsVal::NativeFn(NativeFn::ErrorCtor));

    // Math
    let mut math = BTreeMap::new();
    math.insert("PI".into(), JsVal::Number(std::f64::consts::PI));
    math.insert("E".into(), JsVal::Number(std::f64::consts::E));
    math.insert("LN2".into(), JsVal::Number(std::f64::consts::LN_2));
    math.insert("LN10".into(), JsVal::Number(std::f64::consts::LN_10));
    math.insert("SQRT2".into(), JsVal::Number(std::f64::consts::SQRT_2));
    math.insert("abs".into(), JsVal::NativeFn(NativeFn::MathAbs));
    math.insert("floor".into(), JsVal::NativeFn(NativeFn::MathFloor));
    math.insert("ceil".into(), JsVal::NativeFn(NativeFn::MathCeil));
    math.insert("round".into(), JsVal::NativeFn(NativeFn::MathRound));
    math.insert("min".into(), JsVal::NativeFn(NativeFn::MathMin));
    math.insert("max".into(), JsVal::NativeFn(NativeFn::MathMax));
    math.insert("pow".into(), JsVal::NativeFn(NativeFn::MathPow));
    math.insert("sqrt".into(), JsVal::NativeFn(NativeFn::MathSqrt));
    math.insert("sin".into(), JsVal::NativeFn(NativeFn::MathSin));
    math.insert("cos".into(), JsVal::NativeFn(NativeFn::MathCos));
    math.insert("tan".into(), JsVal::NativeFn(NativeFn::MathTan));
    math.insert("trunc".into(), JsVal::NativeFn(NativeFn::MathTrunc));
    math.insert("sign".into(), JsVal::NativeFn(NativeFn::MathSign));
    math.insert("log".into(), JsVal::NativeFn(NativeFn::MathLog));
    math.insert("exp".into(), JsVal::NativeFn(NativeFn::MathExp));
    math.insert("random".into(), JsVal::NativeFn(NativeFn::MathRandom));
    EnvFrame::define_let(global, "Math", JsVal::Object(Rc::new(RefCell::new(math))));

    // Date (object with `now()` + supports `new Date(...)` in evaluator)
    let mut date_obj = BTreeMap::new();
    date_obj.insert("now".into(), JsVal::NativeFn(NativeFn::DateNow));
    date_obj.insert("__ctor__".into(), JsVal::NativeFn(NativeFn::DateCtor));
    EnvFrame::define_let(global, "Date", JsVal::Object(Rc::new(RefCell::new(date_obj))));

    // JSON
    let mut json_obj = BTreeMap::new();
    json_obj.insert("parse".into(), JsVal::NativeFn(NativeFn::JsonParse));
    json_obj.insert("stringify".into(), JsVal::NativeFn(NativeFn::JsonStringify));
    EnvFrame::define_let(global, "JSON", JsVal::Object(Rc::new(RefCell::new(json_obj))));

    // Object
    let mut object_obj = BTreeMap::new();
    object_obj.insert("keys".into(), JsVal::NativeFn(NativeFn::ObjectKeys));
    object_obj.insert("values".into(), JsVal::NativeFn(NativeFn::ObjectValues));
    object_obj.insert("entries".into(), JsVal::NativeFn(NativeFn::ObjectEntries));
    object_obj.insert("assign".into(), JsVal::NativeFn(NativeFn::ObjectAssign));
    EnvFrame::define_let(global, "Object", JsVal::Object(Rc::new(RefCell::new(object_obj))));

    // Array
    let mut array_obj = BTreeMap::new();
    array_obj.insert("isArray".into(), JsVal::NativeFn(NativeFn::ArrayIsArray));
    EnvFrame::define_let(global, "Array", JsVal::Object(Rc::new(RefCell::new(array_obj))));

    // console
    let mut console_obj = BTreeMap::new();
    console_obj.insert("log".into(), JsVal::NativeFn(NativeFn::ConsoleLog));
    console_obj.insert("warn".into(), JsVal::NativeFn(NativeFn::ConsoleWarn));
    console_obj.insert("error".into(), JsVal::NativeFn(NativeFn::ConsoleError));
    EnvFrame::define_let(
        global,
        "console",
        JsVal::Object(Rc::new(RefCell::new(console_obj))),
    );

    // PixConst (all 5 special rect constants)
    let mut pix_const = BTreeMap::new();
    pix_const.insert("SpRectScreenUnderMouse".into(), JsVal::Number(0.0));
    pix_const.insert("SpRectAllScreen".into(), JsVal::Number(1.0));
    pix_const.insert("SpRectWindowUnderMouse".into(), JsVal::Number(2.0));
    pix_const.insert("SpRectActiveWindow".into(), JsVal::Number(3.0));
    pix_const.insert("SpRectLastShotRect".into(), JsVal::Number(4.0));
    EnvFrame::define_const(
        global,
        "PixConst",
        JsVal::Object(Rc::new(RefCell::new(pix_const))),
    );

    // ShotAction (all 18 post-capture actions)
    let mut shot_action = BTreeMap::new();
    let actions: &[(&str, f64)] = &[
        ("Edit", 0.0),
        ("Copy", 1.0),
        ("Pin", 2.0),
        ("Save", 3.0),
        ("QuickSave", 4.0),
        ("CopyOcrText", 5.0),
        ("Translate", 6.0),
        ("OcrTable", 7.0),
        ("OcrDocument", 8.0),
        ("LatexRecognition", 9.0),
        ("LongShot", 10.0),
        ("GifShot", 11.0),
        ("WinRoi", 12.0),
        ("Print", 13.0),
        ("CopyQRCodeText", 14.0),
        ("CopyQrCodeText", 14.0),
        ("AirDrop", 15.0),
        ("ImageEdit", 16.0),
        ("Close", 17.0),
    ];
    for &(name, code) in actions {
        shot_action.insert(name.into(), JsVal::Number(code));
    }
    EnvFrame::define_const(
        global,
        "ShotAction",
        JsVal::Object(Rc::new(RefCell::new(shot_action))),
    );

    // pixpin.* & swiftpin.* (shared global API object with all 35+ PixPin §7.5 methods)
    let mut api = BTreeMap::new();
    let methods: &[(&str, NativeFn)] = &[
        ("genRect", NativeFn::PixGenRect),
        ("genRectUnderCursor", NativeFn::PixGenRectUnderCursor),
        ("getSpRect", NativeFn::PixGetSpRect),
        ("screenShot", NativeFn::PixScreenShot),
        ("screenShotAndEdit", NativeFn::PixScreenShotAndEdit),
        ("screenShotAndCopy", NativeFn::PixScreenShotAndCopy),
        ("screenShotAndPin", NativeFn::PixScreenShotAndPin),
        ("screenShotAndCopyOcr", NativeFn::PixScreenShotAndCopyOcr),
        ("openCustomScreenShot", NativeFn::PixOpenCustomScreenShot),
        ("setScreenShotRect", NativeFn::PixSetScreenShotRect),
        ("setScreenShotRectRadius", NativeFn::PixSetScreenShotRectRadius),
        ("switchScreenshotMode", NativeFn::PixSwitchScreenshotMode),
        ("directScreenShot", NativeFn::PixDirectScreenShot),
        ("directScreenShotSpRect", NativeFn::PixDirectScreenShotSpRect),
        ("directScreenShotAndSaveTo", NativeFn::PixDirectScreenShotAndSaveTo),
        ("delayScreenShot", NativeFn::PixDelayScreenShot),
        ("delayScreenShotWithTips", NativeFn::PixDelayScreenShotWithTips),
        ("longScreenShot", NativeFn::PixLongScreenShot),
        ("openLongScreenShot", NativeFn::PixOpenLongScreenShot),
        ("gifScreenShot", NativeFn::PixGifScreenShot),
        ("openGifScreenShot", NativeFn::PixOpenGifScreenShot),
        ("gifShotPause", NativeFn::PixGifShotPause),
        ("hasLongShotWidget", NativeFn::PixHasLongShotWidget),
        ("pinFromClipBoard", NativeFn::PixPinFromClipBoard),
        ("pinFromClipboard", NativeFn::PixPinFromClipBoard),
        ("pinFromFiles", NativeFn::PixPinFromFiles),
        ("pinSelectedFile", NativeFn::PixPinSelectedFile),
        ("restoreLastClosedPin", NativeFn::PixRestoreLastClosedPin),
        ("closeAllPin", NativeFn::PixCloseAllPin),
        ("destoryAllPin", NativeFn::PixDestroyAllPin),
        ("destroyAllPin", NativeFn::PixDestroyAllPin),
        ("hideOrShowAllPin", NativeFn::PixHideOrShowAllPin),
        ("isAllPinHide", NativeFn::PixIsAllPinHide),
        ("hideOrShowPinsExceptSelected", NativeFn::PixHideOrShowPinsExceptSelected),
        ("switchPinGroup", NativeFn::PixSwitchPinGroup),
        ("trigMousePenetration", NativeFn::PixTrigMousePenetration),
        ("setAllPinToRoiMode", NativeFn::PixSetAllPinToRoiMode),
        ("unsetAllPinToRoiMode", NativeFn::PixUnsetAllPinToRoiMode),
        ("saveAllPinImageTo", NativeFn::PixSaveAllPinImageTo),
        ("saveAllPinImageWithDialog", NativeFn::PixSaveAllPinImageWithDialog),
        ("translateClipboard", NativeFn::PixTranslateClipboard),
        ("disableShortcuts", NativeFn::PixDisableShortcuts),
        ("isDisableShortcuts", NativeFn::PixIsDisableShortcuts),
        ("moveCursorBy", NativeFn::PixMoveCursorBy),
        (
            "toggleWindowTopmostUnderMouse",
            NativeFn::PixToggleWindowTopmostUnderMouse,
        ),
        ("openConfigurationWindow", NativeFn::PixOpenConfigurationWindow),
        ("openDoc", NativeFn::PixOpenDoc),
        ("runSystem", NativeFn::PixRunSystem),
        ("runSystemSync", NativeFn::PixRunSystemSync),
        ("quit", NativeFn::PixQuit),
    ];
    for &(name, func) in methods {
        api.insert(name.into(), JsVal::NativeFn(func));
    }
    let shared_api = Rc::new(RefCell::new(api));
    EnvFrame::define_const(global, "pixpin", JsVal::Object(Rc::clone(&shared_api)));
    EnvFrame::define_const(global, "swiftpin", JsVal::Object(shared_api));
}

// ============================================================================
// Lexer (with full Template Literal `${...}` support & line-break tracking for ASI)
// ============================================================================

#[derive(Debug, Clone)]
struct SpannedToken {
    kind: Tok,
    preceded_by_newline: bool,
}

#[derive(Debug, Clone, PartialEq)]
enum TemplateTokPart {
    Text(String),
    Expr(Vec<SpannedToken>),
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Number(f64),
    String(String),
    Template(Vec<TemplateTokPart>),
    // Keywords
    Var,
    Let,
    Const,
    Function,
    Return,
    If,
    Else,
    While,
    Do,
    For,
    In,
    Of,
    Break,
    Continue,
    Try,
    Catch,
    Finally,
    Throw,
    Switch,
    Case,
    Default,
    TypeOf,
    Void,
    New,
    True,
    False,
    Null,
    Undefined,
    // Delimiters
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Dot,
    Spread,
    Comma,
    Semi,
    Colon,
    Question,
    Arrow,
    // Operators
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    StarStar,
    PlusPlus,
    MinusMinus,
    Eq,
    EqEq,
    EqEqEq,
    BangEq,
    BangEqEq,
    Lt,
    Le,
    Gt,
    Ge,
    Bang,
    Tilde,
    AndAnd,
    OrOr,
    Nullish,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    UShr,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PercentEq,
    NullishEq,
    Eof,
}

impl PartialEq for SpannedToken {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind
    }
}

fn tokenize(src: &str) -> Result<Vec<SpannedToken>, ScriptError> {
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    let mut saw_newline = false;

    while i < chars.len() {
        let ch = chars[i];
        if ch == '\n' || ch == '\r' {
            saw_newline = true;
            i += 1;
            continue;
        }
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        // Comments
        if ch == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            i += 2;
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if ch == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            let mut closed = false;
            while i + 1 < chars.len() {
                if chars[i] == '\n' {
                    saw_newline = true;
                }
                if chars[i] == '*' && chars[i + 1] == '/' {
                    i += 2;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err(ScriptError::Syntax("unterminated block comment".into()));
            }
            continue;
        }

        let preceded_by_newline = saw_newline;
        saw_newline = false;

        // Strings
        if ch == '\'' || ch == '"' {
            let s = lex_string(&chars, &mut i, ch)?;
            out.push(SpannedToken {
                kind: Tok::String(s),
                preceded_by_newline,
            });
            continue;
        }

        // Template literals
        if ch == '`' {
            let parts = lex_template(&chars, &mut i)?;
            out.push(SpannedToken {
                kind: Tok::Template(parts),
                preceded_by_newline,
            });
            continue;
        }

        // Numbers
        if ch.is_ascii_digit()
            || (ch == '.' && i + 1 < chars.len() && chars[i + 1].is_ascii_digit())
        {
            let num = lex_number(&chars, &mut i)?;
            out.push(SpannedToken {
                kind: Tok::Number(num),
                preceded_by_newline,
            });
            continue;
        }

        // Identifiers & keywords
        if is_ident_start(ch) {
            let start = i;
            i += 1;
            while i < chars.len() && is_ident_continue(chars[i]) {
                i += 1;
            }
            let ident: String = chars[start..i].iter().collect();
            let kind = match ident.as_str() {
                "var" => Tok::Var,
                "let" => Tok::Let,
                "const" => Tok::Const,
                "function" => Tok::Function,
                "return" => Tok::Return,
                "if" => Tok::If,
                "else" => Tok::Else,
                "while" => Tok::While,
                "do" => Tok::Do,
                "for" => Tok::For,
                "in" => Tok::In,
                "of" => Tok::Of,
                "break" => Tok::Break,
                "continue" => Tok::Continue,
                "try" => Tok::Try,
                "catch" => Tok::Catch,
                "finally" => Tok::Finally,
                "throw" => Tok::Throw,
                "switch" => Tok::Switch,
                "case" => Tok::Case,
                "default" => Tok::Default,
                "typeof" => Tok::TypeOf,
                "void" => Tok::Void,
                "new" => Tok::New,
                "true" => Tok::True,
                "false" => Tok::False,
                "null" => Tok::Null,
                "undefined" => Tok::Undefined,
                _ => Tok::Ident(ident),
            };
            out.push(SpannedToken {
                kind,
                preceded_by_newline,
            });
            continue;
        }

        // Operators & punctuators (longest match first)
        let peek1 = chars.get(i + 1).copied();
        let peek2 = chars.get(i + 2).copied();
        let (kind, len) = match (ch, peek1, peek2) {
            ('=', Some('='), Some('=')) => (Tok::EqEqEq, 3),
            ('!', Some('='), Some('=')) => (Tok::BangEqEq, 3),
            ('>', Some('>'), Some('>')) => (Tok::UShr, 3),
            ('?', Some('?'), Some('=')) => (Tok::NullishEq, 3),
            ('.', Some('.'), Some('.')) => (Tok::Spread, 3),
            ('=', Some('='), _) => (Tok::EqEq, 2),
            ('!', Some('='), _) => (Tok::BangEq, 2),
            ('<', Some('='), _) => (Tok::Le, 2),
            ('>', Some('='), _) => (Tok::Ge, 2),
            ('&', Some('&'), _) => (Tok::AndAnd, 2),
            ('|', Some('|'), _) => (Tok::OrOr, 2),
            ('?', Some('?'), _) => (Tok::Nullish, 2),
            ('=', Some('>'), _) => (Tok::Arrow, 2),
            ('+', Some('+'), _) => (Tok::PlusPlus, 2),
            ('-', Some('-'), _) => (Tok::MinusMinus, 2),
            ('+', Some('='), _) => (Tok::PlusEq, 2),
            ('-', Some('='), _) => (Tok::MinusEq, 2),
            ('*', Some('='), _) => (Tok::StarEq, 2),
            ('/', Some('='), _) => (Tok::SlashEq, 2),
            ('%', Some('='), _) => (Tok::PercentEq, 2),
            ('*', Some('*'), _) => (Tok::StarStar, 2),
            ('<', Some('<'), _) => (Tok::Shl, 2),
            ('>', Some('>'), _) => (Tok::Shr, 2),
            ('(', _, _) => (Tok::LParen, 1),
            (')', _, _) => (Tok::RParen, 1),
            ('{', _, _) => (Tok::LBrace, 1),
            ('}', _, _) => (Tok::RBrace, 1),
            ('[', _, _) => (Tok::LBracket, 1),
            (']', _, _) => (Tok::RBracket, 1),
            ('.', _, _) => (Tok::Dot, 1),
            (',', _, _) => (Tok::Comma, 1),
            (';', _, _) => (Tok::Semi, 1),
            (':', _, _) => (Tok::Colon, 1),
            ('?', _, _) => (Tok::Question, 1),
            ('+', _, _) => (Tok::Plus, 1),
            ('-', _, _) => (Tok::Minus, 1),
            ('*', _, _) => (Tok::Star, 1),
            ('/', _, _) => (Tok::Slash, 1),
            ('%', _, _) => (Tok::Percent, 1),
            ('=', _, _) => (Tok::Eq, 1),
            ('<', _, _) => (Tok::Lt, 1),
            ('>', _, _) => (Tok::Gt, 1),
            ('!', _, _) => (Tok::Bang, 1),
            ('~', _, _) => (Tok::Tilde, 1),
            ('&', _, _) => (Tok::BitAnd, 1),
            ('|', _, _) => (Tok::BitOr, 1),
            ('^', _, _) => (Tok::BitXor, 1),
            _ => {
                return Err(ScriptError::Syntax(format!(
                    "unexpected character '{ch}'"
                )));
            }
        };
        i += len;
        out.push(SpannedToken {
            kind,
            preceded_by_newline,
        });
    }

    out.push(SpannedToken {
        kind: Tok::Eof,
        preceded_by_newline: true,
    });
    Ok(out)
}

fn is_ident_start(ch: char) -> bool {
    ch == '_' || ch == '$' || ch.is_alphabetic()
}

fn is_ident_continue(ch: char) -> bool {
    ch == '_' || ch == '$' || ch.is_alphanumeric()
}

fn lex_escape(chars: &[char], i: &mut usize) -> Result<char, ScriptError> {
    if *i >= chars.len() {
        return Err(ScriptError::Syntax("unterminated string escape".into()));
    }
    let esc = chars[*i];
    *i += 1;
    match esc {
        'n' => Ok('\n'),
        'r' => Ok('\r'),
        't' => Ok('\t'),
        '0' => Ok('\0'),
        '\\' => Ok('\\'),
        '\'' => Ok('\''),
        '"' => Ok('"'),
        '`' => Ok('`'),
        '$' => Ok('$'),
        'x' => {
            if *i + 2 > chars.len() {
                return Err(ScriptError::Syntax("invalid \\x escape".into()));
            }
            let hex: String = chars[*i..*i + 2].iter().collect();
            *i += 2;
            let val = u32::from_str_radix(&hex, 16)
                .map_err(|_| ScriptError::Syntax("invalid \\x hex escape".into()))?;
            char::from_u32(val).ok_or_else(|| ScriptError::Syntax("invalid char code".into()))
        }
        'u' => {
            if *i < chars.len() && chars[*i] == '{' {
                *i += 1;
                let start = *i;
                while *i < chars.len() && chars[*i] != '}' {
                    *i += 1;
                }
                if *i >= chars.len() {
                    return Err(ScriptError::Syntax("unterminated \\u{} escape".into()));
                }
                let hex: String = chars[start..*i].iter().collect();
                *i += 1;
                let val = u32::from_str_radix(&hex, 16)
                    .map_err(|_| ScriptError::Syntax("invalid \\u{} escape".into()))?;
                char::from_u32(val)
                    .ok_or_else(|| ScriptError::Syntax("invalid unicode codepoint".into()))
            } else {
                if *i + 4 > chars.len() {
                    return Err(ScriptError::Syntax("invalid \\uXXXX escape".into()));
                }
                let hex: String = chars[*i..*i + 4].iter().collect();
                *i += 4;
                let val = u32::from_str_radix(&hex, 16)
                    .map_err(|_| ScriptError::Syntax("invalid \\uXXXX hex escape".into()))?;
                char::from_u32(val)
                    .ok_or_else(|| ScriptError::Syntax("invalid unicode codepoint".into()))
            }
        }
        other => Ok(other),
    }
}

fn lex_string(chars: &[char], i: &mut usize, quote: char) -> Result<String, ScriptError> {
    *i += 1; // opening quote
    let mut s = String::new();
    while *i < chars.len() {
        let c = chars[*i];
        if c == quote {
            *i += 1;
            return Ok(s);
        }
        if c == '\\' {
            *i += 1;
            s.push(lex_escape(chars, i)?);
        } else {
            s.push(c);
            *i += 1;
        }
    }
    Err(ScriptError::Syntax("unterminated string literal".into()))
}

fn lex_template(chars: &[char], i: &mut usize) -> Result<Vec<TemplateTokPart>, ScriptError> {
    *i += 1; // opening backtick
    let mut parts = Vec::new();
    let mut text = String::new();

    while *i < chars.len() {
        let c = chars[*i];
        if c == '`' {
            *i += 1;
            if !text.is_empty() || parts.is_empty() {
                parts.push(TemplateTokPart::Text(text));
            }
            return Ok(parts);
        }
        if c == '\\' {
            *i += 1;
            text.push(lex_escape(chars, i)?);
            continue;
        }
        if c == '$' && *i + 1 < chars.len() && chars[*i + 1] == '{' {
            if !text.is_empty() {
                parts.push(TemplateTokPart::Text(std::mem::take(&mut text)));
            }
            *i += 2; // skip `${`
            let expr_start = *i;
            let mut brace_depth = 1usize;
            while *i < chars.len() && brace_depth > 0 {
                match chars[*i] {
                    '{' => {
                        brace_depth += 1;
                        *i += 1;
                    }
                    '}' => {
                        brace_depth -= 1;
                        if brace_depth > 0 {
                            *i += 1;
                        }
                    }
                    '\'' | '"' => {
                        let q = chars[*i];
                        let _ = lex_string(chars, i, q)?;
                    }
                    '`' => {
                        let _ = lex_template(chars, i)?;
                    }
                    _ => {
                        *i += 1;
                    }
                }
            }
            if brace_depth != 0 {
                return Err(ScriptError::Syntax(
                    "unterminated '${...}' in template literal".into(),
                ));
            }
            let expr_src: String = chars[expr_start..*i].iter().collect();
            *i += 1; // skip closing `}`
            let expr_tokens = tokenize(&expr_src)?;
            parts.push(TemplateTokPart::Expr(expr_tokens));
            continue;
        }
        text.push(c);
        *i += 1;
    }

    Err(ScriptError::Syntax("unterminated template literal".into()))
}

fn lex_number(chars: &[char], i: &mut usize) -> Result<f64, ScriptError> {
    let start = *i;
    if chars[*i] == '0' && *i + 1 < chars.len() {
        match chars[*i + 1] {
            'x' | 'X' => {
                *i += 2;
                let s = *i;
                while *i < chars.len() && (chars[*i].is_ascii_hexdigit() || chars[*i] == '_') {
                    *i += 1;
                }
                let raw: String = chars[s..*i].iter().filter(|&&c| c != '_').collect();
                return i64::from_str_radix(&raw, 16)
                    .map(|v| v as f64)
                    .map_err(|_| ScriptError::Syntax(format!("invalid hex literal 0x{raw}")));
            }
            'b' | 'B' => {
                *i += 2;
                let s = *i;
                while *i < chars.len() && matches!(chars[*i], '0' | '1' | '_') {
                    *i += 1;
                }
                let raw: String = chars[s..*i].iter().filter(|&&c| c != '_').collect();
                return i64::from_str_radix(&raw, 2)
                    .map(|v| v as f64)
                    .map_err(|_| ScriptError::Syntax(format!("invalid binary literal 0b{raw}")));
            }
            'o' | 'O' => {
                *i += 2;
                let s = *i;
                while *i < chars.len() && (matches!(chars[*i], '0'..='7') || chars[*i] == '_') {
                    *i += 1;
                }
                let raw: String = chars[s..*i].iter().filter(|&&c| c != '_').collect();
                return i64::from_str_radix(&raw, 8)
                    .map(|v| v as f64)
                    .map_err(|_| ScriptError::Syntax(format!("invalid octal literal 0o{raw}")));
            }
            _ => {}
        }
    }

    while *i < chars.len() && (chars[*i].is_ascii_digit() || chars[*i] == '_') {
        *i += 1;
    }
    if *i < chars.len() && chars[*i] == '.' {
        *i += 1;
        while *i < chars.len() && (chars[*i].is_ascii_digit() || chars[*i] == '_') {
            *i += 1;
        }
    }
    if *i < chars.len() && (chars[*i] == 'e' || chars[*i] == 'E') {
        *i += 1;
        if *i < chars.len() && (chars[*i] == '+' || chars[*i] == '-') {
            *i += 1;
        }
        while *i < chars.len() && (chars[*i].is_ascii_digit() || chars[*i] == '_') {
            *i += 1;
        }
    }
    let raw: String = chars[start..*i].iter().filter(|&&c| c != '_').collect();
    raw.parse::<f64>()
        .map_err(|_| ScriptError::Syntax(format!("invalid number literal '{raw}'")))
}

// ============================================================================
// AST & Recursive-Descent Parser
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VarKind {
    Var,
    Let,
    Const,
}

#[derive(Debug, Clone)]
enum Pattern {
    Ident(String),
    Array(Vec<Option<Pattern>>),
    Object(Vec<(String, Pattern)>),
}

#[derive(Debug, Clone)]
struct Param {
    name: String,
    default: Option<Expr>,
    is_rest: bool,
}

#[derive(Debug, Clone)]
enum Stmt {
    Empty,
    Block(Vec<Stmt>),
    VarDecl {
        kind: VarKind,
        decls: Vec<(Pattern, Option<Expr>)>,
    },
    FnDecl {
        name: String,
        params: Vec<Param>,
        body: Vec<Stmt>,
    },
    If {
        cond: Expr,
        then_br: Box<Stmt>,
        else_br: Option<Box<Stmt>>,
    },
    While {
        cond: Expr,
        body: Box<Stmt>,
    },
    DoWhile {
        body: Box<Stmt>,
        cond: Expr,
    },
    For {
        init: Option<Box<Stmt>>,
        cond: Option<Expr>,
        update: Option<Expr>,
        body: Box<Stmt>,
    },
    ForOf {
        kind: Option<VarKind>,
        pattern: Pattern,
        iter: Expr,
        body: Box<Stmt>,
    },
    ForIn {
        kind: Option<VarKind>,
        pattern: Pattern,
        obj: Expr,
        body: Box<Stmt>,
    },
    Switch {
        disc: Expr,
        cases: Vec<(Option<Expr>, Vec<Stmt>)>,
    },
    Return(Option<Expr>),
    Break,
    Continue,
    Try {
        try_block: Vec<Stmt>,
        catch_param: Option<String>,
        catch_block: Option<Vec<Stmt>>,
        finally_block: Option<Vec<Stmt>>,
    },
    Throw(Expr),
    Expr(Expr),
}

#[derive(Debug, Clone)]
enum Lit {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(String),
}

#[derive(Debug, Clone)]
enum TemplateExprPart {
    Text(String),
    Expr(Expr),
}

#[derive(Debug, Clone)]
enum ArrayElem {
    Single(Expr),
    Spread(Expr),
}

#[derive(Debug, Clone)]
enum ObjectProp {
    KeyVal(PropKey, Expr),
    Spread(Expr),
}

#[derive(Debug, Clone)]
enum PropKey {
    Static(String),
    Computed(Expr),
}

#[derive(Debug, Clone)]
enum CallArg {
    Single(Expr),
    Spread(Expr),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnaryOp {
    Neg,
    Pos,
    Not,
    BitNot,
    TypeOf,
    Void,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UpdateOp {
    Inc,
    Dec,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Pow,
    Eq,
    Ne,
    StrictEq,
    StrictNe,
    Lt,
    Le,
    Gt,
    Ge,
    In,
    BitOr,
    BitXor,
    BitAnd,
    Shl,
    Shr,
    UShr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogOp {
    And,
    Or,
    Nullish,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AssignOp {
    Set,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Nullish,
}

#[derive(Debug, Clone)]
enum MemberProp {
    Ident(String),
    Computed(Box<Expr>),
}

#[derive(Debug, Clone)]
enum Expr {
    Lit(Lit),
    Ident(String),
    Array(Vec<ArrayElem>),
    Object(Vec<ObjectProp>),
    Template(Vec<TemplateExprPart>),
    FnExpr {
        name: Option<String>,
        params: Vec<Param>,
        body: Vec<Stmt>,
    },
    ArrowFn {
        params: Vec<Param>,
        body: FnBody,
    },
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    Update {
        op: UpdateOp,
        prefix: bool,
        target: Box<Expr>,
    },
    Binary {
        op: BinOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Logical {
        op: LogOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Ternary {
        cond: Box<Expr>,
        then_expr: Box<Expr>,
        else_expr: Box<Expr>,
    },
    Assign {
        op: AssignOp,
        target: Box<Expr>,
        value: Box<Expr>,
    },
    Member {
        object: Box<Expr>,
        prop: MemberProp,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<CallArg>,
    },
    New {
        callee: Box<Expr>,
        args: Vec<CallArg>,
    },
}

struct Parser {
    tokens: Vec<SpannedToken>,
    pos: usize,
}

impl Parser {
    fn new(tokens: Vec<SpannedToken>) -> Self {
        Self { tokens, pos: 0 }
    }

    fn peek(&self) -> &Tok {
        self.tokens
            .get(self.pos)
            .map(|t| &t.kind)
            .unwrap_or(&Tok::Eof)
    }

    fn peek_at(&self, offset: usize) -> &Tok {
        self.tokens
            .get(self.pos + offset)
            .map(|t| &t.kind)
            .unwrap_or(&Tok::Eof)
    }

    fn peek_newline(&self) -> bool {
        self.tokens
            .get(self.pos)
            .map(|t| t.preceded_by_newline)
            .unwrap_or(true)
    }

    fn advance(&mut self) -> Tok {
        let tok = self.peek().clone();
        if self.pos < self.tokens.len() {
            self.pos += 1;
        }
        tok
    }

    fn check(&self, expected: &Tok) -> bool {
        self.peek() == expected
    }

    fn eat(&mut self, expected: &Tok) -> bool {
        if self.check(expected) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, expected: &Tok) -> Result<(), ScriptError> {
        if self.eat(expected) {
            Ok(())
        } else {
            Err(ScriptError::Syntax(format!(
                "expected {expected:?}, found {:?}",
                self.peek()
            )))
        }
    }

    fn eat_semi(&mut self) {
        let _ = self.eat(&Tok::Semi);
    }

    fn expect_ident(&mut self) -> Result<String, ScriptError> {
        match self.advance() {
            Tok::Ident(name) => Ok(name),
            other => Err(ScriptError::Syntax(format!(
                "expected identifier, found {other:?}"
            ))),
        }
    }

    fn expect_prop_name(&mut self) -> Result<String, ScriptError> {
        match self.advance() {
            Tok::Ident(s) | Tok::String(s) => Ok(s),
            Tok::Number(n) => Ok(format_js_number(n)),
            Tok::Default => Ok("default".into()),
            Tok::In => Ok("in".into()),
            Tok::Of => Ok("of".into()),
            Tok::Catch => Ok("catch".into()),
            Tok::Finally => Ok("finally".into()),
            Tok::Return => Ok("return".into()),
            Tok::New => Ok("new".into()),
            Tok::Try => Ok("try".into()),
            Tok::If => Ok("if".into()),
            Tok::Else => Ok("else".into()),
            Tok::For => Ok("for".into()),
            Tok::While => Ok("while".into()),
            Tok::Switch => Ok("switch".into()),
            Tok::Case => Ok("case".into()),
            Tok::True => Ok("true".into()),
            Tok::False => Ok("false".into()),
            Tok::Null => Ok("null".into()),
            Tok::Undefined => Ok("undefined".into()),
            Tok::TypeOf => Ok("typeof".into()),
            Tok::Void => Ok("void".into()),
            other => Err(ScriptError::Syntax(format!(
                "expected property name, found {other:?}"
            ))),
        }
    }

    fn parse_program(&mut self) -> Result<Vec<Stmt>, ScriptError> {
        let mut stmts = Vec::new();
        while !self.check(&Tok::Eof) {
            stmts.push(self.parse_stmt()?);
        }
        Ok(stmts)
    }

    fn parse_block_stmts(&mut self) -> Result<Vec<Stmt>, ScriptError> {
        self.expect(&Tok::LBrace)?;
        let mut stmts = Vec::new();
        while !self.check(&Tok::RBrace) && !self.check(&Tok::Eof) {
            stmts.push(self.parse_stmt()?);
        }
        self.expect(&Tok::RBrace)?;
        Ok(stmts)
    }

    fn parse_stmt(&mut self) -> Result<Stmt, ScriptError> {
        match self.peek() {
            Tok::Semi => {
                self.advance();
                Ok(Stmt::Empty)
            }
            Tok::LBrace => Ok(Stmt::Block(self.parse_block_stmts()?)),
            Tok::Var | Tok::Let | Tok::Const => self.parse_var_decl(true),
            Tok::Function => self.parse_fn_decl(),
            Tok::If => self.parse_if(),
            Tok::While => self.parse_while(),
            Tok::Do => self.parse_do_while(),
            Tok::For => self.parse_for(),
            Tok::Switch => self.parse_switch(),
            Tok::Return => {
                self.advance();
                if self.check(&Tok::Semi)
                    || self.check(&Tok::RBrace)
                    || self.check(&Tok::Eof)
                    || self.peek_newline()
                {
                    self.eat_semi();
                    Ok(Stmt::Return(None))
                } else {
                    let expr = self.parse_expr()?;
                    self.eat_semi();
                    Ok(Stmt::Return(Some(expr)))
                }
            }
            Tok::Break => {
                self.advance();
                self.eat_semi();
                Ok(Stmt::Break)
            }
            Tok::Continue => {
                self.advance();
                self.eat_semi();
                Ok(Stmt::Continue)
            }
            Tok::Try => self.parse_try(),
            Tok::Throw => {
                self.advance();
                let expr = self.parse_expr()?;
                self.eat_semi();
                Ok(Stmt::Throw(expr))
            }
            _ => {
                let expr = self.parse_expr()?;
                self.eat_semi();
                Ok(Stmt::Expr(expr))
            }
        }
    }

    fn parse_pattern(&mut self) -> Result<Pattern, ScriptError> {
        match self.peek() {
            Tok::LBracket => {
                self.advance();
                let mut elems = Vec::new();
                while !self.check(&Tok::RBracket) && !self.check(&Tok::Eof) {
                    if self.eat(&Tok::Comma) {
                        elems.push(None);
                        continue;
                    }
                    elems.push(Some(self.parse_pattern()?));
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(&Tok::RBracket)?;
                Ok(Pattern::Array(elems))
            }
            Tok::LBrace => {
                self.advance();
                let mut props = Vec::new();
                while !self.check(&Tok::RBrace) && !self.check(&Tok::Eof) {
                    let key = self.expect_prop_name()?;
                    let pat = if self.eat(&Tok::Colon) {
                        self.parse_pattern()?
                    } else {
                        Pattern::Ident(key.clone())
                    };
                    props.push((key, pat));
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(&Tok::RBrace)?;
                Ok(Pattern::Object(props))
            }
            _ => Ok(Pattern::Ident(self.expect_ident()?)),
        }
    }

    fn parse_var_decl(&mut self, consume_semi: bool) -> Result<Stmt, ScriptError> {
        let kind = match self.advance() {
            Tok::Var => VarKind::Var,
            Tok::Let => VarKind::Let,
            Tok::Const => VarKind::Const,
            _ => unreachable!(),
        };
        let mut decls = Vec::new();
        loop {
            let pat = self.parse_pattern()?;
            let init = if self.eat(&Tok::Eq) {
                Some(self.parse_assign()?)
            } else {
                None
            };
            decls.push((pat, init));
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        if consume_semi {
            self.eat_semi();
        }
        Ok(Stmt::VarDecl { kind, decls })
    }

    fn parse_params(&mut self) -> Result<Vec<Param>, ScriptError> {
        self.expect(&Tok::LParen)?;
        let mut params = Vec::new();
        while !self.check(&Tok::RParen) && !self.check(&Tok::Eof) {
            let is_rest = self.eat(&Tok::Spread);
            let name = self.expect_ident()?;
            let default = if !is_rest && self.eat(&Tok::Eq) {
                Some(self.parse_assign()?)
            } else {
                None
            };
            params.push(Param {
                name,
                default,
                is_rest,
            });
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(&Tok::RParen)?;
        Ok(params)
    }

    fn parse_fn_decl(&mut self) -> Result<Stmt, ScriptError> {
        self.expect(&Tok::Function)?;
        let name = self.expect_ident()?;
        let params = self.parse_params()?;
        let body = self.parse_block_stmts()?;
        Ok(Stmt::FnDecl { name, params, body })
    }

    fn parse_if(&mut self) -> Result<Stmt, ScriptError> {
        self.expect(&Tok::If)?;
        self.expect(&Tok::LParen)?;
        let cond = self.parse_expr()?;
        self.expect(&Tok::RParen)?;
        let then_br = Box::new(self.parse_stmt()?);
        let else_br = if self.eat(&Tok::Else) {
            Some(Box::new(self.parse_stmt()?))
        } else {
            None
        };
        Ok(Stmt::If {
            cond,
            then_br,
            else_br,
        })
    }

    fn parse_while(&mut self) -> Result<Stmt, ScriptError> {
        self.expect(&Tok::While)?;
        self.expect(&Tok::LParen)?;
        let cond = self.parse_expr()?;
        self.expect(&Tok::RParen)?;
        let body = Box::new(self.parse_stmt()?);
        Ok(Stmt::While { cond, body })
    }

    fn parse_do_while(&mut self) -> Result<Stmt, ScriptError> {
        self.expect(&Tok::Do)?;
        let body = Box::new(self.parse_stmt()?);
        self.expect(&Tok::While)?;
        self.expect(&Tok::LParen)?;
        let cond = self.parse_expr()?;
        self.expect(&Tok::RParen)?;
        self.eat_semi();
        Ok(Stmt::DoWhile { body, cond })
    }

    fn parse_for(&mut self) -> Result<Stmt, ScriptError> {
        self.expect(&Tok::For)?;
        self.expect(&Tok::LParen)?;

        // Check for `for (let/const/var pat of/in ...)`
        if matches!(self.peek(), Tok::Var | Tok::Let | Tok::Const) {
            let save = self.pos;
            let kind = match self.advance() {
                Tok::Var => VarKind::Var,
                Tok::Let => VarKind::Let,
                Tok::Const => VarKind::Const,
                _ => unreachable!(),
            };
            if let Ok(pat) = self.parse_pattern() {
                if self.eat(&Tok::Of) {
                    let iter = self.parse_expr()?;
                    self.expect(&Tok::RParen)?;
                    let body = Box::new(self.parse_stmt()?);
                    return Ok(Stmt::ForOf {
                        kind: Some(kind),
                        pattern: pat,
                        iter,
                        body,
                    });
                }
                if self.eat(&Tok::In) {
                    let obj = self.parse_expr()?;
                    self.expect(&Tok::RParen)?;
                    let body = Box::new(self.parse_stmt()?);
                    return Ok(Stmt::ForIn {
                        kind: Some(kind),
                        pattern: pat,
                        obj,
                        body,
                    });
                }
            }
            self.pos = save;
        }

        // Standard C-style `for (init; cond; update)`
        let init = if self.eat(&Tok::Semi) {
            None
        } else if matches!(self.peek(), Tok::Var | Tok::Let | Tok::Const) {
            let decl = self.parse_var_decl(false)?;
            self.expect(&Tok::Semi)?;
            Some(Box::new(decl))
        } else {
            let expr = self.parse_expr()?;
            self.expect(&Tok::Semi)?;
            Some(Box::new(Stmt::Expr(expr)))
        };

        let cond = if self.check(&Tok::Semi) {
            None
        } else {
            Some(self.parse_expr()?)
        };
        self.expect(&Tok::Semi)?;

        let update = if self.check(&Tok::RParen) {
            None
        } else {
            Some(self.parse_expr()?)
        };
        self.expect(&Tok::RParen)?;

        let body = Box::new(self.parse_stmt()?);
        Ok(Stmt::For {
            init,
            cond,
            update,
            body,
        })
    }

    fn parse_switch(&mut self) -> Result<Stmt, ScriptError> {
        self.expect(&Tok::Switch)?;
        self.expect(&Tok::LParen)?;
        let disc = self.parse_expr()?;
        self.expect(&Tok::RParen)?;
        self.expect(&Tok::LBrace)?;
        let mut cases = Vec::new();
        while !self.check(&Tok::RBrace) && !self.check(&Tok::Eof) {
            let test = if self.eat(&Tok::Case) {
                let e = self.parse_expr()?;
                self.expect(&Tok::Colon)?;
                Some(e)
            } else if self.eat(&Tok::Default) {
                self.expect(&Tok::Colon)?;
                None
            } else {
                return Err(ScriptError::Syntax(
                    "expected 'case' or 'default' in switch".into(),
                ));
            };
            let mut body = Vec::new();
            while !self.check(&Tok::Case)
                && !self.check(&Tok::Default)
                && !self.check(&Tok::RBrace)
                && !self.check(&Tok::Eof)
            {
                body.push(self.parse_stmt()?);
            }
            cases.push((test, body));
        }
        self.expect(&Tok::RBrace)?;
        Ok(Stmt::Switch { disc, cases })
    }

    fn parse_try(&mut self) -> Result<Stmt, ScriptError> {
        self.expect(&Tok::Try)?;
        let try_block = self.parse_block_stmts()?;
        let (catch_param, catch_block) = if self.eat(&Tok::Catch) {
            let param = if self.eat(&Tok::LParen) {
                let name = self.expect_ident()?;
                self.expect(&Tok::RParen)?;
                Some(name)
            } else {
                None
            };
            (param, Some(self.parse_block_stmts()?))
        } else {
            (None, None)
        };
        let finally_block = if self.eat(&Tok::Finally) {
            Some(self.parse_block_stmts()?)
        } else {
            None
        };
        if catch_block.is_none() && finally_block.is_none() {
            return Err(ScriptError::Syntax(
                "try statement requires catch or finally".into(),
            ));
        }
        Ok(Stmt::Try {
            try_block,
            catch_param,
            catch_block,
            finally_block,
        })
    }

    // ---- Expressions ----

    fn parse_expr(&mut self) -> Result<Expr, ScriptError> {
        self.parse_assign()
    }

    fn try_parse_arrow_fn(&mut self) -> Result<Option<Expr>, ScriptError> {
        let save = self.pos;
        // Single-ident arrow: `x => ...`
        if let Tok::Ident(name) = self.peek().clone() {
            if self.peek_at(1) == &Tok::Arrow {
                self.advance();
                self.advance();
                let body = self.parse_arrow_body()?;
                return Ok(Some(Expr::ArrowFn {
                    params: vec![Param {
                        name,
                        default: None,
                        is_rest: false,
                    }],
                    body,
                }));
            }
        }
        // Parenthesized param list: `(a, b = 1) => ...`
        if self.check(&Tok::LParen) {
            if let Ok(params) = self.parse_params() {
                if self.eat(&Tok::Arrow) {
                    let body = self.parse_arrow_body()?;
                    return Ok(Some(Expr::ArrowFn { params, body }));
                }
            }
            self.pos = save;
        }
        Ok(None)
    }

    fn parse_arrow_body(&mut self) -> Result<FnBody, ScriptError> {
        if self.check(&Tok::LBrace) {
            Ok(FnBody::Block(self.parse_block_stmts()?))
        } else {
            Ok(FnBody::Expr(Box::new(self.parse_assign()?)))
        }
    }

    fn parse_assign(&mut self) -> Result<Expr, ScriptError> {
        if let Some(arrow) = self.try_parse_arrow_fn()? {
            return Ok(arrow);
        }
        let left = self.parse_ternary()?;
        let op = match self.peek() {
            Tok::Eq => Some(AssignOp::Set),
            Tok::PlusEq => Some(AssignOp::Add),
            Tok::MinusEq => Some(AssignOp::Sub),
            Tok::StarEq => Some(AssignOp::Mul),
            Tok::SlashEq => Some(AssignOp::Div),
            Tok::PercentEq => Some(AssignOp::Rem),
            Tok::NullishEq => Some(AssignOp::Nullish),
            _ => None,
        };
        if let Some(op) = op {
            self.advance();
            let value = self.parse_assign()?;
            return Ok(Expr::Assign {
                op,
                target: Box::new(left),
                value: Box::new(value),
            });
        }
        Ok(left)
    }

    fn parse_ternary(&mut self) -> Result<Expr, ScriptError> {
        let cond = self.parse_nullish()?;
        if self.eat(&Tok::Question) {
            let then_expr = self.parse_assign()?;
            self.expect(&Tok::Colon)?;
            let else_expr = self.parse_assign()?;
            return Ok(Expr::Ternary {
                cond: Box::new(cond),
                then_expr: Box::new(then_expr),
                else_expr: Box::new(else_expr),
            });
        }
        Ok(cond)
    }

    fn parse_nullish(&mut self) -> Result<Expr, ScriptError> {
        let mut expr = self.parse_or()?;
        while self.eat(&Tok::Nullish) {
            let right = self.parse_or()?;
            expr = Expr::Logical {
                op: LogOp::Nullish,
                left: Box::new(expr),
                right: Box::new(right),
            };
        }
        Ok(expr)
    }

    fn parse_or(&mut self) -> Result<Expr, ScriptError> {
        let mut expr = self.parse_and()?;
        while self.eat(&Tok::OrOr) {
            let right = self.parse_and()?;
            expr = Expr::Logical {
                op: LogOp::Or,
                left: Box::new(expr),
                right: Box::new(right),
            };
        }
        Ok(expr)
    }

    fn parse_and(&mut self) -> Result<Expr, ScriptError> {
        let mut expr = self.parse_bit_or()?;
        while self.eat(&Tok::AndAnd) {
            let right = self.parse_bit_or()?;
            expr = Expr::Logical {
                op: LogOp::And,
                left: Box::new(expr),
                right: Box::new(right),
            };
        }
        Ok(expr)
    }

    fn parse_bit_or(&mut self) -> Result<Expr, ScriptError> {
        let mut expr = self.parse_bit_xor()?;
        while self.eat(&Tok::BitOr) {
            let right = self.parse_bit_xor()?;
            expr = Expr::Binary {
                op: BinOp::BitOr,
                left: Box::new(expr),
                right: Box::new(right),
            };
        }
        Ok(expr)
    }

    fn parse_bit_xor(&mut self) -> Result<Expr, ScriptError> {
        let mut expr = self.parse_bit_and()?;
        while self.eat(&Tok::BitXor) {
            let right = self.parse_bit_and()?;
            expr = Expr::Binary {
                op: BinOp::BitXor,
                left: Box::new(expr),
                right: Box::new(right),
            };
        }
        Ok(expr)
    }

    fn parse_bit_and(&mut self) -> Result<Expr, ScriptError> {
        let mut expr = self.parse_equality()?;
        while self.eat(&Tok::BitAnd) {
            let right = self.parse_equality()?;
            expr = Expr::Binary {
                op: BinOp::BitAnd,
                left: Box::new(expr),
                right: Box::new(right),
            };
        }
        Ok(expr)
    }

    fn parse_equality(&mut self) -> Result<Expr, ScriptError> {
        let mut expr = self.parse_relational()?;
        loop {
            let op = match self.peek() {
                Tok::EqEq => BinOp::Eq,
                Tok::BangEq => BinOp::Ne,
                Tok::EqEqEq => BinOp::StrictEq,
                Tok::BangEqEq => BinOp::StrictNe,
                _ => break,
            };
            self.advance();
            let right = self.parse_relational()?;
            expr = Expr::Binary {
                op,
                left: Box::new(expr),
                right: Box::new(right),
            };
        }
        Ok(expr)
    }

    fn parse_relational(&mut self) -> Result<Expr, ScriptError> {
        let mut expr = self.parse_shift()?;
        loop {
            let op = match self.peek() {
                Tok::Lt => BinOp::Lt,
                Tok::Le => BinOp::Le,
                Tok::Gt => BinOp::Gt,
                Tok::Ge => BinOp::Ge,
                Tok::In => BinOp::In,
                _ => break,
            };
            self.advance();
            let right = self.parse_shift()?;
            expr = Expr::Binary {
                op,
                left: Box::new(expr),
                right: Box::new(right),
            };
        }
        Ok(expr)
    }

    fn parse_shift(&mut self) -> Result<Expr, ScriptError> {
        let mut expr = self.parse_additive()?;
        loop {
            let op = match self.peek() {
                Tok::Shl => BinOp::Shl,
                Tok::Shr => BinOp::Shr,
                Tok::UShr => BinOp::UShr,
                _ => break,
            };
            self.advance();
            let right = self.parse_additive()?;
            expr = Expr::Binary {
                op,
                left: Box::new(expr),
                right: Box::new(right),
            };
        }
        Ok(expr)
    }

    fn parse_additive(&mut self) -> Result<Expr, ScriptError> {
        let mut expr = self.parse_multiplicative()?;
        loop {
            let op = match self.peek() {
                Tok::Plus => BinOp::Add,
                Tok::Minus => BinOp::Sub,
                _ => break,
            };
            self.advance();
            let right = self.parse_multiplicative()?;
            expr = Expr::Binary {
                op,
                left: Box::new(expr),
                right: Box::new(right),
            };
        }
        Ok(expr)
    }

    fn parse_multiplicative(&mut self) -> Result<Expr, ScriptError> {
        let mut expr = self.parse_power()?;
        loop {
            let op = match self.peek() {
                Tok::Star => BinOp::Mul,
                Tok::Slash => BinOp::Div,
                Tok::Percent => BinOp::Rem,
                _ => break,
            };
            self.advance();
            let right = self.parse_power()?;
            expr = Expr::Binary {
                op,
                left: Box::new(expr),
                right: Box::new(right),
            };
        }
        Ok(expr)
    }

    fn parse_power(&mut self) -> Result<Expr, ScriptError> {
        let left = self.parse_unary()?;
        if self.eat(&Tok::StarStar) {
            let right = self.parse_power()?;
            return Ok(Expr::Binary {
                op: BinOp::Pow,
                left: Box::new(left),
                right: Box::new(right),
            });
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Expr, ScriptError> {
        match self.peek() {
            Tok::Minus => {
                self.advance();
                Ok(Expr::Unary {
                    op: UnaryOp::Neg,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            Tok::Plus => {
                self.advance();
                Ok(Expr::Unary {
                    op: UnaryOp::Pos,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            Tok::Bang => {
                self.advance();
                Ok(Expr::Unary {
                    op: UnaryOp::Not,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            Tok::Tilde => {
                self.advance();
                Ok(Expr::Unary {
                    op: UnaryOp::BitNot,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            Tok::TypeOf => {
                self.advance();
                Ok(Expr::Unary {
                    op: UnaryOp::TypeOf,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            Tok::Void => {
                self.advance();
                Ok(Expr::Unary {
                    op: UnaryOp::Void,
                    expr: Box::new(self.parse_unary()?),
                })
            }
            Tok::PlusPlus => {
                self.advance();
                Ok(Expr::Update {
                    op: UpdateOp::Inc,
                    prefix: true,
                    target: Box::new(self.parse_unary()?),
                })
            }
            Tok::MinusMinus => {
                self.advance();
                Ok(Expr::Update {
                    op: UpdateOp::Dec,
                    prefix: true,
                    target: Box::new(self.parse_unary()?),
                })
            }
            Tok::New => {
                self.advance();
                let mut callee = self.parse_primary()?;
                while self.check(&Tok::Dot) || self.check(&Tok::LBracket) {
                    if self.eat(&Tok::Dot) {
                        let prop = self.expect_prop_name()?;
                        callee = Expr::Member {
                            object: Box::new(callee),
                            prop: MemberProp::Ident(prop),
                        };
                    } else if self.eat(&Tok::LBracket) {
                        let idx = self.parse_expr()?;
                        self.expect(&Tok::RBracket)?;
                        callee = Expr::Member {
                            object: Box::new(callee),
                            prop: MemberProp::Computed(Box::new(idx)),
                        };
                    }
                }
                let args = if self.check(&Tok::LParen) {
                    self.parse_call_args()?
                } else {
                    Vec::new()
                };
                let mut expr = Expr::New {
                    callee: Box::new(callee),
                    args,
                };
                // Allow chained member/call after `new Foo()`
                expr = self.parse_postfix_tail(expr)?;
                Ok(expr)
            }
            _ => self.parse_postfix(),
        }
    }

    fn parse_postfix(&mut self) -> Result<Expr, ScriptError> {
        let base = self.parse_primary()?;
        self.parse_postfix_tail(base)
    }

    fn parse_postfix_tail(&mut self, mut expr: Expr) -> Result<Expr, ScriptError> {
        loop {
            if self.eat(&Tok::Dot) {
                let prop = self.expect_prop_name()?;
                expr = Expr::Member {
                    object: Box::new(expr),
                    prop: MemberProp::Ident(prop),
                };
            } else if self.eat(&Tok::LBracket) {
                let idx = self.parse_expr()?;
                self.expect(&Tok::RBracket)?;
                expr = Expr::Member {
                    object: Box::new(expr),
                    prop: MemberProp::Computed(Box::new(idx)),
                };
            } else if self.check(&Tok::LParen) {
                let args = self.parse_call_args()?;
                expr = Expr::Call {
                    callee: Box::new(expr),
                    args,
                };
            } else if !self.peek_newline() && self.eat(&Tok::PlusPlus) {
                expr = Expr::Update {
                    op: UpdateOp::Inc,
                    prefix: false,
                    target: Box::new(expr),
                };
            } else if !self.peek_newline() && self.eat(&Tok::MinusMinus) {
                expr = Expr::Update {
                    op: UpdateOp::Dec,
                    prefix: false,
                    target: Box::new(expr),
                };
            } else {
                break;
            }
        }
        Ok(expr)
    }

    fn parse_call_args(&mut self) -> Result<Vec<CallArg>, ScriptError> {
        self.expect(&Tok::LParen)?;
        let mut args = Vec::new();
        while !self.check(&Tok::RParen) && !self.check(&Tok::Eof) {
            if self.eat(&Tok::Spread) {
                args.push(CallArg::Spread(self.parse_assign()?));
            } else {
                args.push(CallArg::Single(self.parse_assign()?));
            }
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(&Tok::RParen)?;
        Ok(args)
    }

    fn parse_primary(&mut self) -> Result<Expr, ScriptError> {
        match self.advance() {
            Tok::Undefined => Ok(Expr::Lit(Lit::Undefined)),
            Tok::Null => Ok(Expr::Lit(Lit::Null)),
            Tok::True => Ok(Expr::Lit(Lit::Bool(true))),
            Tok::False => Ok(Expr::Lit(Lit::Bool(false))),
            Tok::Number(n) => Ok(Expr::Lit(Lit::Number(n))),
            Tok::String(s) => Ok(Expr::Lit(Lit::String(s))),
            Tok::Ident(name) => Ok(Expr::Ident(name)),
            Tok::Template(parts) => {
                let mut ast_parts = Vec::with_capacity(parts.len());
                for part in parts {
                    match part {
                        TemplateTokPart::Text(t) => ast_parts.push(TemplateExprPart::Text(t)),
                        TemplateTokPart::Expr(toks) => {
                            let mut sub = Parser::new(toks);
                            let e = sub.parse_expr()?;
                            ast_parts.push(TemplateExprPart::Expr(e));
                        }
                    }
                }
                Ok(Expr::Template(ast_parts))
            }
            Tok::LParen => {
                let expr = self.parse_expr()?;
                self.expect(&Tok::RParen)?;
                Ok(expr)
            }
            Tok::LBracket => {
                let mut elems = Vec::new();
                while !self.check(&Tok::RBracket) && !self.check(&Tok::Eof) {
                    if self.eat(&Tok::Spread) {
                        elems.push(ArrayElem::Spread(self.parse_assign()?));
                    } else {
                        elems.push(ArrayElem::Single(self.parse_assign()?));
                    }
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(&Tok::RBracket)?;
                Ok(Expr::Array(elems))
            }
            Tok::LBrace => {
                let mut props = Vec::new();
                while !self.check(&Tok::RBrace) && !self.check(&Tok::Eof) {
                    if self.eat(&Tok::Spread) {
                        props.push(ObjectProp::Spread(self.parse_assign()?));
                    } else if self.eat(&Tok::LBracket) {
                        let key_expr = self.parse_expr()?;
                        self.expect(&Tok::RBracket)?;
                        self.expect(&Tok::Colon)?;
                        let val = self.parse_assign()?;
                        props.push(ObjectProp::KeyVal(PropKey::Computed(key_expr), val));
                    } else {
                        let key = self.expect_prop_name()?;
                        if self.eat(&Tok::Colon) {
                            let val = self.parse_assign()?;
                            props.push(ObjectProp::KeyVal(PropKey::Static(key), val));
                        } else if self.check(&Tok::LParen) {
                            let params = self.parse_params()?;
                            let body = self.parse_block_stmts()?;
                            props.push(ObjectProp::KeyVal(
                                PropKey::Static(key.clone()),
                                Expr::FnExpr {
                                    name: Some(key),
                                    params,
                                    body,
                                },
                            ));
                        } else {
                            props.push(ObjectProp::KeyVal(
                                PropKey::Static(key.clone()),
                                Expr::Ident(key),
                            ));
                        }
                    }
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(&Tok::RBrace)?;
                Ok(Expr::Object(props))
            }
            Tok::Function => {
                let name = if let Tok::Ident(n) = self.peek().clone() {
                    self.advance();
                    Some(n)
                } else {
                    None
                };
                let params = self.parse_params()?;
                let body = self.parse_block_stmts()?;
                Ok(Expr::FnExpr { name, params, body })
            }
            other => Err(ScriptError::Syntax(format!(
                "unexpected token {other:?} in expression"
            ))),
        }
    }
}

// ============================================================================
// Tree-Walk Evaluator
// ============================================================================

enum Flow {
    Normal(JsVal),
    Return(JsVal),
    Break,
    Continue,
    Throw(JsVal),
}

struct EvalCtx<'a> {
    host: &'a mut dyn ScriptHost,
    console_logs: &'a mut Vec<String>,
    steps: usize,
    max_steps: usize,
    depth: usize,
    rng_state: u64,
}

fn hoist_functions(stmts: &[Stmt], env: &EnvRef) {
    for stmt in stmts {
        if let Stmt::FnDecl { name, params, body } = stmt {
            let func = JsVal::Function(Rc::new(JsFunction {
                name: Some(name.clone()),
                params: params.clone(),
                body: FnBody::Block(body.clone()),
                env: Rc::clone(env),
            }));
            EnvFrame::define_var(env, name, func);
        }
    }
}

impl<'a> EvalCtx<'a> {
    fn tick(&mut self) -> Result<(), ScriptError> {
        self.steps += 1;
        if self.steps > self.max_steps {
            return Err(ScriptError::Timeout(format!(
                "script exceeded {} execution steps",
                self.max_steps
            )));
        }
        Ok(())
    }

    fn next_random(&mut self) -> f64 {
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_state = x;
        (x >> 11) as f64 / ((1u64 << 53) as f64)
    }

    fn bind_pattern(&mut self, pat: &Pattern, val: JsVal, kind: Option<VarKind>, env: &EnvRef) -> Result<(), ScriptError> {
        match pat {
            Pattern::Ident(name) => match kind {
                Some(VarKind::Var) => EnvFrame::define_var(env, name, val),
                Some(VarKind::Let) => EnvFrame::define_let(env, name, val),
                Some(VarKind::Const) => EnvFrame::define_const(env, name, val),
                None => EnvFrame::set(env, name, val)?,
            },
            Pattern::Array(elems) => {
                let items: Vec<JsVal> = match val {
                    JsVal::Array(arr) => arr.borrow().clone(),
                    JsVal::String(s) => s.chars().map(|c| JsVal::String(c.to_string())).collect(),
                    _ => Vec::new(),
                };
                for (idx, sub) in elems.iter().enumerate() {
                    if let Some(sub_pat) = sub {
                        let elem = items.get(idx).cloned().unwrap_or(JsVal::Undefined);
                        self.bind_pattern(sub_pat, elem, kind, env)?;
                    }
                }
            }
            Pattern::Object(props) => {
                for (key, sub_pat) in props {
                    let prop_val = get_property(&val, key)?;
                    self.bind_pattern(sub_pat, prop_val, kind, env)?;
                }
            }
        }
        Ok(())
    }

    fn eval_block(&mut self, stmts: &[Stmt], env: &EnvRef) -> Result<Flow, ScriptError> {
        hoist_functions(stmts, env);
        let mut last = JsVal::Undefined;
        for stmt in stmts {
            match self.eval_stmt(stmt, env)? {
                Flow::Normal(v) => last = v,
                other => return Ok(other),
            }
        }
        Ok(Flow::Normal(last))
    }

    fn eval_stmt(&mut self, stmt: &Stmt, env: &EnvRef) -> Result<Flow, ScriptError> {
        self.tick()?;
        match stmt {
            Stmt::Empty => Ok(Flow::Normal(JsVal::Undefined)),
            Stmt::Block(stmts) => {
                let child = EnvFrame::new_child(env, false);
                self.eval_block(stmts, &child)
            }
            Stmt::VarDecl { kind, decls } => {
                for (pat, init) in decls {
                    let val = if let Some(expr) = init {
                        match self.eval_expr(expr, env)? {
                            Flow::Normal(v) => v,
                            other => return Ok(other),
                        }
                    } else {
                        JsVal::Undefined
                    };
                    self.bind_pattern(pat, val, Some(*kind), env)?;
                }
                Ok(Flow::Normal(JsVal::Undefined))
            }
            Stmt::FnDecl { name, params, body } => {
                let func = JsVal::Function(Rc::new(JsFunction {
                    name: Some(name.clone()),
                    params: params.clone(),
                    body: FnBody::Block(body.clone()),
                    env: Rc::clone(env),
                }));
                EnvFrame::define_var(env, name, func);
                Ok(Flow::Normal(JsVal::Undefined))
            }
            Stmt::If {
                cond,
                then_br,
                else_br,
            } => {
                let c = match self.eval_expr(cond, env)? {
                    Flow::Normal(v) => v,
                    other => return Ok(other),
                };
                if c.is_truthy() {
                    self.eval_stmt(then_br, env)
                } else if let Some(el) = else_br {
                    self.eval_stmt(el, env)
                } else {
                    Ok(Flow::Normal(JsVal::Undefined))
                }
            }
            Stmt::While { cond, body } => {
                let mut last = JsVal::Undefined;
                loop {
                    self.tick()?;
                    let c = match self.eval_expr(cond, env)? {
                        Flow::Normal(v) => v,
                        other => return Ok(other),
                    };
                    if !c.is_truthy() {
                        break;
                    }
                    match self.eval_stmt(body, env)? {
                        Flow::Normal(v) => last = v,
                        Flow::Continue => continue,
                        Flow::Break => break,
                        other => return Ok(other),
                    }
                }
                Ok(Flow::Normal(last))
            }
            Stmt::DoWhile { body, cond } => {
                let mut last = JsVal::Undefined;
                loop {
                    self.tick()?;
                    match self.eval_stmt(body, env)? {
                        Flow::Normal(v) => last = v,
                        Flow::Continue => {}
                        Flow::Break => break,
                        other => return Ok(other),
                    }
                    let c = match self.eval_expr(cond, env)? {
                        Flow::Normal(v) => v,
                        other => return Ok(other),
                    };
                    if !c.is_truthy() {
                        break;
                    }
                }
                Ok(Flow::Normal(last))
            }
            Stmt::For {
                init,
                cond,
                update,
                body,
            } => {
                let loop_env = EnvFrame::new_child(env, false);
                if let Some(init_stmt) = init {
                    match self.eval_stmt(init_stmt, &loop_env)? {
                        Flow::Normal(_) => {}
                        other => return Ok(other),
                    }
                }
                let mut last = JsVal::Undefined;
                loop {
                    self.tick()?;
                    if let Some(cond_expr) = cond {
                        let c = match self.eval_expr(cond_expr, &loop_env)? {
                            Flow::Normal(v) => v,
                            other => return Ok(other),
                        };
                        if !c.is_truthy() {
                            break;
                        }
                    }
                    match self.eval_stmt(body, &loop_env)? {
                        Flow::Normal(v) => last = v,
                        Flow::Continue => {}
                        Flow::Break => break,
                        other => return Ok(other),
                    }
                    if let Some(upd) = update {
                        match self.eval_expr(upd, &loop_env)? {
                            Flow::Normal(_) => {}
                            other => return Ok(other),
                        }
                    }
                }
                Ok(Flow::Normal(last))
            }
            Stmt::ForOf {
                kind,
                pattern,
                iter,
                body,
            } => {
                let iter_val = match self.eval_expr(iter, env)? {
                    Flow::Normal(v) => v,
                    other => return Ok(other),
                };
                let items: Vec<JsVal> = match iter_val {
                    JsVal::Array(arr) => arr.borrow().clone(),
                    JsVal::String(s) => s.chars().map(|c| JsVal::String(c.to_string())).collect(),
                    _ => {
                        return Err(ScriptError::TypeError(
                            "for..of target is not iterable".into(),
                        ));
                    }
                };
                let mut last = JsVal::Undefined;
                for item in items {
                    self.tick()?;
                    let iter_env = EnvFrame::new_child(env, false);
                    self.bind_pattern(pattern, item, *kind, &iter_env)?;
                    match self.eval_stmt(body, &iter_env)? {
                        Flow::Normal(v) => last = v,
                        Flow::Continue => continue,
                        Flow::Break => break,
                        other => return Ok(other),
                    }
                }
                Ok(Flow::Normal(last))
            }
            Stmt::ForIn {
                kind,
                pattern,
                obj,
                body,
            } => {
                let target = match self.eval_expr(obj, env)? {
                    Flow::Normal(v) => v,
                    other => return Ok(other),
                };
                let keys: Vec<String> = match target {
                    JsVal::Object(map) => map.borrow().keys().cloned().collect(),
                    JsVal::Array(arr) => (0..arr.borrow().len()).map(|i| i.to_string()).collect(),
                    JsVal::Rect(_) => vec!["x".into(), "y".into(), "width".into(), "height".into()],
                    _ => Vec::new(),
                };
                let mut last = JsVal::Undefined;
                for k in keys {
                    self.tick()?;
                    let iter_env = EnvFrame::new_child(env, false);
                    self.bind_pattern(pattern, JsVal::String(k), *kind, &iter_env)?;
                    match self.eval_stmt(body, &iter_env)? {
                        Flow::Normal(v) => last = v,
                        Flow::Continue => continue,
                        Flow::Break => break,
                        other => return Ok(other),
                    }
                }
                Ok(Flow::Normal(last))
            }
            Stmt::Switch { disc, cases } => {
                let dv = match self.eval_expr(disc, env)? {
                    Flow::Normal(v) => v,
                    other => return Ok(other),
                };
                let mut matched_idx = None;
                let mut default_idx = None;
                for (idx, (test, _)) in cases.iter().enumerate() {
                    if let Some(expr) = test {
                        let tv = match self.eval_expr(expr, env)? {
                            Flow::Normal(v) => v,
                            other => return Ok(other),
                        };
                        if dv.strict_eq(&tv) {
                            matched_idx = Some(idx);
                            break;
                        }
                    } else {
                        default_idx = Some(idx);
                    }
                }
                let start = matched_idx.or(default_idx);
                let mut last = JsVal::Undefined;
                if let Some(start_idx) = start {
                    let sw_env = EnvFrame::new_child(env, false);
                    'cases: for (_, body) in &cases[start_idx..] {
                        for s in body {
                            match self.eval_stmt(s, &sw_env)? {
                                Flow::Normal(v) => last = v,
                                Flow::Break => break 'cases,
                                other => return Ok(other),
                            }
                        }
                    }
                }
                Ok(Flow::Normal(last))
            }
            Stmt::Return(expr) => {
                let v = if let Some(e) = expr {
                    match self.eval_expr(e, env)? {
                        Flow::Normal(val) => val,
                        other => return Ok(other),
                    }
                } else {
                    JsVal::Undefined
                };
                Ok(Flow::Return(v))
            }
            Stmt::Break => Ok(Flow::Break),
            Stmt::Continue => Ok(Flow::Continue),
            Stmt::Throw(expr) => {
                let v = match self.eval_expr(expr, env)? {
                    Flow::Normal(val) => val,
                    other => return Ok(other),
                };
                Ok(Flow::Throw(v))
            }
            Stmt::Try {
                try_block,
                catch_param,
                catch_block,
                finally_block,
            } => {
                let try_env = EnvFrame::new_child(env, false);
                let mut outcome = match self.eval_block(try_block, &try_env) {
                    Ok(flow) => Ok(flow),
                    Err(ScriptError::Runtime(msg)) | Err(ScriptError::TypeError(msg)) => {
                        Ok(Flow::Throw(make_error_obj("Error", &msg)))
                    }
                    Err(fatal) => Err(fatal),
                }?;

                if let Flow::Throw(thrown) = outcome {
                    if let Some(cb) = catch_block {
                        let catch_env = EnvFrame::new_child(env, false);
                        if let Some(p) = catch_param {
                            EnvFrame::define_let(&catch_env, p, thrown);
                        }
                        outcome = self.eval_block(cb, &catch_env)?;
                    } else {
                        outcome = Flow::Throw(thrown);
                    }
                }

                if let Some(fb) = finally_block {
                    let fin_env = EnvFrame::new_child(env, false);
                    match self.eval_block(fb, &fin_env)? {
                        Flow::Normal(_) => {}
                        abrupt => return Ok(abrupt),
                    }
                }
                Ok(outcome)
            }
            Stmt::Expr(expr) => self.eval_expr(expr, env),
        }
    }

    fn eval_expr(&mut self, expr: &Expr, env: &EnvRef) -> Result<Flow, ScriptError> {
        self.tick()?;
        match expr {
            Expr::Lit(lit) => Ok(Flow::Normal(match lit {
                Lit::Undefined => JsVal::Undefined,
                Lit::Null => JsVal::Null,
                Lit::Bool(b) => JsVal::Bool(*b),
                Lit::Number(n) => JsVal::Number(*n),
                Lit::String(s) => JsVal::String(s.clone()),
            })),
            Expr::Ident(name) => {
                let val = EnvFrame::get(env, name).ok_or_else(|| {
                    ScriptError::Runtime(format!("ReferenceError: {name} is not defined"))
                })?;
                Ok(Flow::Normal(val))
            }
            Expr::Array(elems) => {
                let mut out = Vec::with_capacity(elems.len());
                for elem in elems {
                    match elem {
                        ArrayElem::Single(e) => match self.eval_expr(e, env)? {
                            Flow::Normal(v) => out.push(v),
                            other => return Ok(other),
                        },
                        ArrayElem::Spread(e) => {
                            let v = match self.eval_expr(e, env)? {
                                Flow::Normal(v) => v,
                                other => return Ok(other),
                            };
                            match v {
                                JsVal::Array(arr) => out.extend(arr.borrow().iter().cloned()),
                                JsVal::String(s) => {
                                    out.extend(s.chars().map(|c| JsVal::String(c.to_string())));
                                }
                                _ => {
                                    return Err(ScriptError::TypeError(
                                        "spread syntax requires an iterable".into(),
                                    ));
                                }
                            }
                        }
                    }
                }
                Ok(Flow::Normal(JsVal::Array(Rc::new(RefCell::new(out)))))
            }
            Expr::Object(props) => {
                let mut map = BTreeMap::new();
                for prop in props {
                    match prop {
                        ObjectProp::KeyVal(key, val_expr) => {
                            let k = match key {
                                PropKey::Static(s) => s.clone(),
                                PropKey::Computed(ke) => match self.eval_expr(ke, env)? {
                                    Flow::Normal(v) => v.to_js_string(),
                                    other => return Ok(other),
                                },
                            };
                            let v = match self.eval_expr(val_expr, env)? {
                                Flow::Normal(v) => v,
                                other => return Ok(other),
                            };
                            map.insert(k, v);
                        }
                        ObjectProp::Spread(se) => {
                            let v = match self.eval_expr(se, env)? {
                                Flow::Normal(v) => v,
                                other => return Ok(other),
                            };
                            if let JsVal::Object(src) = v {
                                for (k, val) in src.borrow().iter() {
                                    map.insert(k.clone(), val.clone());
                                }
                            }
                        }
                    }
                }
                Ok(Flow::Normal(JsVal::Object(Rc::new(RefCell::new(map)))))
            }
            Expr::Template(parts) => {
                let mut out = String::new();
                for part in parts {
                    match part {
                        TemplateExprPart::Text(t) => out.push_str(t),
                        TemplateExprPart::Expr(e) => match self.eval_expr(e, env)? {
                            Flow::Normal(v) => out.push_str(&v.to_js_string()),
                            other => return Ok(other),
                        },
                    }
                }
                Ok(Flow::Normal(JsVal::String(out)))
            }
            Expr::FnExpr { name, params, body } => Ok(Flow::Normal(JsVal::Function(Rc::new(
                JsFunction {
                    name: name.clone(),
                    params: params.clone(),
                    body: FnBody::Block(body.clone()),
                    env: Rc::clone(env),
                },
            )))),
            Expr::ArrowFn { params, body } => Ok(Flow::Normal(JsVal::Function(Rc::new(
                JsFunction {
                    name: None,
                    params: params.clone(),
                    body: body.clone(),
                    env: Rc::clone(env),
                },
            )))),
            Expr::Unary { op, expr } => {
                if *op == UnaryOp::TypeOf {
                    if let Expr::Ident(name) = expr.as_ref() {
                        let t = EnvFrame::get(env, name)
                            .map(|v| v.typeof_str())
                            .unwrap_or("undefined");
                        return Ok(Flow::Normal(JsVal::String(t.into())));
                    }
                }
                let val = match self.eval_expr(expr, env)? {
                    Flow::Normal(v) => v,
                    other => return Ok(other),
                };
                let res = match op {
                    UnaryOp::Neg => JsVal::Number(-val.to_number()),
                    UnaryOp::Pos => JsVal::Number(val.to_number()),
                    UnaryOp::Not => JsVal::Bool(!val.is_truthy()),
                    UnaryOp::BitNot => JsVal::Number((!val.to_i32()) as f64),
                    UnaryOp::TypeOf => JsVal::String(val.typeof_str().into()),
                    UnaryOp::Void => JsVal::Undefined,
                };
                Ok(Flow::Normal(res))
            }
            Expr::Update { op, prefix, target } => {
                let delta = if *op == UpdateOp::Inc { 1.0 } else { -1.0 };
                let old_val = match self.eval_expr(target, env)? {
                    Flow::Normal(v) => v.to_number(),
                    other => return Ok(other),
                };
                let new_val = JsVal::Number(old_val + delta);
                self.assign_target(target, new_val.clone(), env)?;
                Ok(Flow::Normal(if *prefix {
                    new_val
                } else {
                    JsVal::Number(old_val)
                }))
            }
            Expr::Binary { op, left, right } => {
                let l = match self.eval_expr(left, env)? {
                    Flow::Normal(v) => v,
                    other => return Ok(other),
                };
                let r = match self.eval_expr(right, env)? {
                    Flow::Normal(v) => v,
                    other => return Ok(other),
                };
                Ok(Flow::Normal(eval_binary(*op, l, r)?))
            }
            Expr::Logical { op, left, right } => {
                let l = match self.eval_expr(left, env)? {
                    Flow::Normal(v) => v,
                    other => return Ok(other),
                };
                match op {
                    LogOp::And => {
                        if !l.is_truthy() {
                            Ok(Flow::Normal(l))
                        } else {
                            self.eval_expr(right, env)
                        }
                    }
                    LogOp::Or => {
                        if l.is_truthy() {
                            Ok(Flow::Normal(l))
                        } else {
                            self.eval_expr(right, env)
                        }
                    }
                    LogOp::Nullish => {
                        if !l.is_nullish() {
                            Ok(Flow::Normal(l))
                        } else {
                            self.eval_expr(right, env)
                        }
                    }
                }
            }
            Expr::Ternary {
                cond,
                then_expr,
                else_expr,
            } => {
                let c = match self.eval_expr(cond, env)? {
                    Flow::Normal(v) => v,
                    other => return Ok(other),
                };
                if c.is_truthy() {
                    self.eval_expr(then_expr, env)
                } else {
                    self.eval_expr(else_expr, env)
                }
            }
            Expr::Assign { op, target, value } => {
                if *op == AssignOp::Nullish {
                    let cur = match self.eval_expr(target, env)? {
                        Flow::Normal(v) => v,
                        other => return Ok(other),
                    };
                    if !cur.is_nullish() {
                        return Ok(Flow::Normal(cur));
                    }
                }
                let rhs = match self.eval_expr(value, env)? {
                    Flow::Normal(v) => v,
                    other => return Ok(other),
                };
                let final_val = match op {
                    AssignOp::Set | AssignOp::Nullish => rhs,
                    AssignOp::Add => {
                        let cur = match self.eval_expr(target, env)? {
                            Flow::Normal(v) => v,
                            other => return Ok(other),
                        };
                        eval_binary(BinOp::Add, cur, rhs)?
                    }
                    AssignOp::Sub => {
                        let cur = match self.eval_expr(target, env)? {
                            Flow::Normal(v) => v,
                            other => return Ok(other),
                        };
                        eval_binary(BinOp::Sub, cur, rhs)?
                    }
                    AssignOp::Mul => {
                        let cur = match self.eval_expr(target, env)? {
                            Flow::Normal(v) => v,
                            other => return Ok(other),
                        };
                        eval_binary(BinOp::Mul, cur, rhs)?
                    }
                    AssignOp::Div => {
                        let cur = match self.eval_expr(target, env)? {
                            Flow::Normal(v) => v,
                            other => return Ok(other),
                        };
                        eval_binary(BinOp::Div, cur, rhs)?
                    }
                    AssignOp::Rem => {
                        let cur = match self.eval_expr(target, env)? {
                            Flow::Normal(v) => v,
                            other => return Ok(other),
                        };
                        eval_binary(BinOp::Rem, cur, rhs)?
                    }
                };
                self.assign_target(target, final_val.clone(), env)?;
                Ok(Flow::Normal(final_val))
            }
            Expr::Member { object, prop } => {
                let obj = match self.eval_expr(object, env)? {
                    Flow::Normal(v) => v,
                    other => return Ok(other),
                };
                let key = match prop {
                    MemberProp::Ident(k) => k.clone(),
                    MemberProp::Computed(e) => match self.eval_expr(e, env)? {
                        Flow::Normal(v) => v.to_js_string(),
                        other => return Ok(other),
                    },
                };
                Ok(Flow::Normal(get_property(&obj, &key)?))
            }
            Expr::Call { callee, args } => {
                let mut eval_args = Vec::with_capacity(args.len());
                for arg in args {
                    match arg {
                        CallArg::Single(e) => match self.eval_expr(e, env)? {
                            Flow::Normal(v) => eval_args.push(v),
                            other => return Ok(other),
                        },
                        CallArg::Spread(e) => {
                            let v = match self.eval_expr(e, env)? {
                                Flow::Normal(v) => v,
                                other => return Ok(other),
                            };
                            if let JsVal::Array(arr) = v {
                                eval_args.extend(arr.borrow().iter().cloned());
                            } else {
                                return Err(ScriptError::TypeError(
                                    "spread call argument must be an array".into(),
                                ));
                            }
                        }
                    }
                }

                // Method call (`receiver.method(...)` or `receiver[key](...)`)
                if let Expr::Member { object, prop } = callee.as_ref() {
                    let receiver = match self.eval_expr(object, env)? {
                        Flow::Normal(v) => v,
                        other => return Ok(other),
                    };
                    let method_name = match prop {
                        MemberProp::Ident(k) => k.clone(),
                        MemberProp::Computed(e) => match self.eval_expr(e, env)? {
                            Flow::Normal(v) => v.to_js_string(),
                            other => return Ok(other),
                        },
                    };
                    if let Some(res) =
                        self.try_call_builtin_method(&receiver, &method_name, &eval_args)?
                    {
                        return Ok(res);
                    }
                    let func_val = get_property(&receiver, &method_name)?;
                    return self.call_value(func_val, Some(receiver), eval_args);
                }

                let func_val = match self.eval_expr(callee, env)? {
                    Flow::Normal(v) => v,
                    other => return Ok(other),
                };
                self.call_value(func_val, None, eval_args)
            }
            Expr::New { callee, args } => {
                let mut eval_args = Vec::with_capacity(args.len());
                for arg in args {
                    match arg {
                        CallArg::Single(e) => match self.eval_expr(e, env)? {
                            Flow::Normal(v) => eval_args.push(v),
                            other => return Ok(other),
                        },
                        CallArg::Spread(e) => {
                            if let Flow::Normal(JsVal::Array(arr)) = self.eval_expr(e, env)? {
                                eval_args.extend(arr.borrow().iter().cloned());
                            }
                        }
                    }
                }
                let ctor = match self.eval_expr(callee, env)? {
                    Flow::Normal(v) => v,
                    other => return Ok(other),
                };
                match ctor {
                    JsVal::Object(ref map) => {
                        if let Some(JsVal::NativeFn(NativeFn::DateCtor)) = map.borrow().get("__ctor__") {
                            return self.call_native(NativeFn::DateCtor, &eval_args);
                        }
                        Err(ScriptError::TypeError("constructor is not callable".into()))
                    }
                    JsVal::NativeFn(NativeFn::ErrorCtor) => {
                        self.call_native(NativeFn::ErrorCtor, &eval_args)
                    }
                    JsVal::Function(func) => {
                        let instance = JsVal::Object(Rc::new(RefCell::new(BTreeMap::new())));
                        match self.call_js_fn(&func, Some(instance.clone()), eval_args)? {
                            Flow::Normal(JsVal::Object(o)) => Ok(Flow::Normal(JsVal::Object(o))),
                            Flow::Normal(_) => Ok(Flow::Normal(instance)),
                            other => Ok(other),
                        }
                    }
                    _ => Err(ScriptError::TypeError("target is not a constructor".into())),
                }
            }
        }
    }

    fn assign_target(&mut self, target: &Expr, value: JsVal, env: &EnvRef) -> Result<(), ScriptError> {
        match target {
            Expr::Ident(name) => EnvFrame::set(env, name, value),
            Expr::Member { object, prop } => {
                let obj = match self.eval_expr(object, env)? {
                    Flow::Normal(v) => v,
                    _ => return Err(ScriptError::Runtime("invalid assignment target".into())),
                };
                let key = match prop {
                    MemberProp::Ident(k) => k.clone(),
                    MemberProp::Computed(e) => match self.eval_expr(e, env)? {
                        Flow::Normal(v) => v.to_js_string(),
                        _ => return Err(ScriptError::Runtime("invalid property key".into())),
                    },
                };
                match obj {
                    JsVal::Object(map) => {
                        map.borrow_mut().insert(key, value);
                        Ok(())
                    }
                    JsVal::Array(arr) => {
                        if let Ok(idx) = key.parse::<usize>() {
                            let mut borrow = arr.borrow_mut();
                            if idx >= borrow.len() {
                                borrow.resize(idx + 1, JsVal::Undefined);
                            }
                            borrow[idx] = value;
                            Ok(())
                        } else {
                            Err(ScriptError::TypeError(format!(
                                "cannot assign non-index property '{key}' on Array"
                            )))
                        }
                    }
                    _ => Err(ScriptError::TypeError(
                        "cannot set property on primitive value".into(),
                    )),
                }
            }
            _ => Err(ScriptError::Syntax("invalid left-hand side in assignment".into())),
        }
    }

    fn call_value(
        &mut self,
        callee: JsVal,
        this_val: Option<JsVal>,
        args: Vec<JsVal>,
    ) -> Result<Flow, ScriptError> {
        match callee {
            JsVal::Function(func) => self.call_js_fn(&func, this_val, args),
            JsVal::NativeFn(native) => self.call_native(native, &args),
            _ => Err(ScriptError::TypeError(format!(
                "'{}' is not a function",
                callee.to_js_string()
            ))),
        }
    }

    fn call_js_fn(
        &mut self,
        func: &JsFunction,
        this_val: Option<JsVal>,
        args: Vec<JsVal>,
    ) -> Result<Flow, ScriptError> {
        if self.depth >= MAX_CALL_DEPTH {
            return Err(ScriptError::Runtime("RangeError: maximum call stack size exceeded".into()));
        }
        self.depth += 1;
        let call_env = EnvFrame::new_child(&func.env, true);
        if let Some(t) = this_val {
            EnvFrame::define_const(&call_env, "this", t);
        }
        for (idx, param) in func.params.iter().enumerate() {
            if param.is_rest {
                let rest = if idx < args.len() {
                    args[idx..].to_vec()
                } else {
                    Vec::new()
                };
                EnvFrame::define_let(&call_env, &param.name, JsVal::Array(Rc::new(RefCell::new(rest))));
                break;
            }
            let val = match args.get(idx) {
                Some(v) if !matches!(v, JsVal::Undefined) => v.clone(),
                _ => {
                    if let Some(def) = &param.default {
                        match self.eval_expr(def, &call_env)? {
                            Flow::Normal(v) => v,
                            other => {
                                self.depth -= 1;
                                return Ok(other);
                            }
                        }
                    } else {
                        JsVal::Undefined
                    }
                }
            };
            EnvFrame::define_let(&call_env, &param.name, val);
        }

        let res = match &func.body {
            FnBody::Expr(expr) => self.eval_expr(expr, &call_env),
            FnBody::Block(stmts) => match self.eval_block(stmts, &call_env)? {
                Flow::Return(v) => Ok(Flow::Normal(v)),
                Flow::Normal(_) => Ok(Flow::Normal(JsVal::Undefined)),
                other => Ok(other),
            },
        };
        self.depth -= 1;
        res
    }

    // ---- Built-in Prototype Methods (String, Array, Number, Date) ----

    fn try_call_builtin_method(
        &mut self,
        receiver: &JsVal,
        method: &str,
        args: &[JsVal],
    ) -> Result<Option<Flow>, ScriptError> {
        match receiver {
            JsVal::String(s) => {
                let res = eval_string_method(s, method, args)?;
                Ok(res.map(Flow::Normal))
            }
            JsVal::Array(arr) => self.eval_array_method(arr, method, args),
            JsVal::Number(n) => {
                let res = match method {
                    "toFixed" => {
                        let digits = args.first().map(|v| v.to_u32()).unwrap_or(0).min(20) as usize;
                        Some(JsVal::String(format!("{:.*}", digits, n)))
                    }
                    "toString" => {
                        let radix = args.first().map(|v| v.to_u32()).unwrap_or(10);
                        if radix == 16 {
                            Some(JsVal::String(format!("{:x}", *n as i64)))
                        } else if radix == 2 {
                            Some(JsVal::String(format!("{:b}", *n as i64)))
                        } else if radix == 8 {
                            Some(JsVal::String(format!("{:o}", *n as i64)))
                        } else {
                            Some(JsVal::String(format_js_number(*n)))
                        }
                    }
                    _ => None,
                };
                Ok(res.map(Flow::Normal))
            }
            JsVal::Date(ms) => {
                let dt = Local
                    .timestamp_millis_opt(*ms)
                    .single()
                    .unwrap_or_else(Local::now);
                let res = match method {
                    "getTime" => Some(JsVal::Number(*ms as f64)),
                    "getFullYear" => Some(JsVal::Number(dt.year() as f64)),
                    "getMonth" => Some(JsVal::Number(dt.month0() as f64)),
                    "getDate" => Some(JsVal::Number(dt.day() as f64)),
                    "getDay" => Some(JsVal::Number(dt.weekday().num_days_from_sunday() as f64)),
                    "getHours" => Some(JsVal::Number(dt.hour() as f64)),
                    "getMinutes" => Some(JsVal::Number(dt.minute() as f64)),
                    "getSeconds" => Some(JsVal::Number(dt.second() as f64)),
                    "getMilliseconds" => Some(JsVal::Number((dt.nanosecond() / 1_000_000) as f64)),
                    "toISOString" => Some(JsVal::String(format_date_iso(*ms))),
                    "toString" => Some(JsVal::String(dt.to_rfc3339())),
                    _ => None,
                };
                Ok(res.map(Flow::Normal))
            }
            _ => Ok(None),
        }
    }

    fn eval_array_method(
        &mut self,
        arr: &Rc<RefCell<Vec<JsVal>>>,
        method: &str,
        args: &[JsVal],
    ) -> Result<Option<Flow>, ScriptError> {
        match method {
            "push" => {
                let mut b = arr.borrow_mut();
                for a in args {
                    b.push(a.clone());
                }
                Ok(Some(Flow::Normal(JsVal::Number(b.len() as f64))))
            }
            "pop" => Ok(Some(Flow::Normal(
                arr.borrow_mut().pop().unwrap_or(JsVal::Undefined),
            ))),
            "shift" => {
                let mut b = arr.borrow_mut();
                let v = if b.is_empty() {
                    JsVal::Undefined
                } else {
                    b.remove(0)
                };
                Ok(Some(Flow::Normal(v)))
            }
            "unshift" => {
                let mut b = arr.borrow_mut();
                for (i, a) in args.iter().enumerate() {
                    b.insert(i, a.clone());
                }
                Ok(Some(Flow::Normal(JsVal::Number(b.len() as f64))))
            }
            "join" => {
                let sep = args
                    .first()
                    .filter(|v| !matches!(v, JsVal::Undefined))
                    .map(JsVal::to_js_string)
                    .unwrap_or_else(|| ",".into());
                let out = arr
                    .borrow()
                    .iter()
                    .map(|v| {
                        if v.is_nullish() {
                            String::new()
                        } else {
                            v.to_js_string()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(&sep);
                Ok(Some(Flow::Normal(JsVal::String(out))))
            }
            "slice" => {
                let b = arr.borrow();
                let len = b.len() as i32;
                let start = normalize_slice_index(args.first(), 0, len);
                let end = normalize_slice_index(args.get(1), len, len);
                let out = if start < end {
                    b[start..end].to_vec()
                } else {
                    Vec::new()
                };
                Ok(Some(Flow::Normal(JsVal::Array(Rc::new(RefCell::new(out))))))
            }
            "concat" => {
                let mut out = arr.borrow().clone();
                for a in args {
                    if let JsVal::Array(other) = a {
                        out.extend(other.borrow().iter().cloned());
                    } else {
                        out.push(a.clone());
                    }
                }
                Ok(Some(Flow::Normal(JsVal::Array(Rc::new(RefCell::new(out))))))
            }
            "includes" => {
                let needle = args.first().cloned().unwrap_or(JsVal::Undefined);
                let found = arr.borrow().iter().any(|v| v.strict_eq(&needle));
                Ok(Some(Flow::Normal(JsVal::Bool(found))))
            }
            "indexOf" => {
                let needle = args.first().cloned().unwrap_or(JsVal::Undefined);
                let idx = arr
                    .borrow()
                    .iter()
                    .position(|v| v.strict_eq(&needle))
                    .map(|i| i as f64)
                    .unwrap_or(-1.0);
                Ok(Some(Flow::Normal(JsVal::Number(idx))))
            }
            "reverse" => {
                arr.borrow_mut().reverse();
                Ok(Some(Flow::Normal(JsVal::Array(Rc::clone(arr)))))
            }
            "flat" => {
                let mut out = Vec::new();
                for item in arr.borrow().iter() {
                    if let JsVal::Array(sub) = item {
                        out.extend(sub.borrow().iter().cloned());
                    } else {
                        out.push(item.clone());
                    }
                }
                Ok(Some(Flow::Normal(JsVal::Array(Rc::new(RefCell::new(out))))))
            }
            "map" => {
                let cb = args.first().cloned().unwrap_or(JsVal::Undefined);
                let snapshot = arr.borrow().clone();
                let mut out = Vec::with_capacity(snapshot.len());
                for (i, item) in snapshot.into_iter().enumerate() {
                    match self.call_value(
                        cb.clone(),
                        None,
                        vec![item, JsVal::Number(i as f64), JsVal::Array(Rc::clone(arr))],
                    )? {
                        Flow::Normal(v) => out.push(v),
                        other => return Ok(Some(other)),
                    }
                }
                Ok(Some(Flow::Normal(JsVal::Array(Rc::new(RefCell::new(out))))))
            }
            "filter" => {
                let cb = args.first().cloned().unwrap_or(JsVal::Undefined);
                let snapshot = arr.borrow().clone();
                let mut out = Vec::new();
                for (i, item) in snapshot.into_iter().enumerate() {
                    match self.call_value(
                        cb.clone(),
                        None,
                        vec![
                            item.clone(),
                            JsVal::Number(i as f64),
                            JsVal::Array(Rc::clone(arr)),
                        ],
                    )? {
                        Flow::Normal(v) if v.is_truthy() => out.push(item),
                        Flow::Normal(_) => {}
                        other => return Ok(Some(other)),
                    }
                }
                Ok(Some(Flow::Normal(JsVal::Array(Rc::new(RefCell::new(out))))))
            }
            "forEach" => {
                let cb = args.first().cloned().unwrap_or(JsVal::Undefined);
                let snapshot = arr.borrow().clone();
                for (i, item) in snapshot.into_iter().enumerate() {
                    match self.call_value(
                        cb.clone(),
                        None,
                        vec![item, JsVal::Number(i as f64), JsVal::Array(Rc::clone(arr))],
                    )? {
                        Flow::Normal(_) => {}
                        other => return Ok(Some(other)),
                    }
                }
                Ok(Some(Flow::Normal(JsVal::Undefined)))
            }
            "reduce" => {
                let cb = args.first().cloned().unwrap_or(JsVal::Undefined);
                let snapshot = arr.borrow().clone();
                let (mut acc, start_idx) = if let Some(init) = args.get(1) {
                    (init.clone(), 0)
                } else if !snapshot.is_empty() {
                    (snapshot[0].clone(), 1)
                } else {
                    return Err(ScriptError::TypeError(
                        "Reduce of empty array with no initial value".into(),
                    ));
                };
                for (i, item) in snapshot.into_iter().enumerate().skip(start_idx) {
                    match self.call_value(
                        cb.clone(),
                        None,
                        vec![acc, item, JsVal::Number(i as f64)],
                    )? {
                        Flow::Normal(v) => acc = v,
                        other => return Ok(Some(other)),
                    }
                }
                Ok(Some(Flow::Normal(acc)))
            }
            "find" => {
                let cb = args.first().cloned().unwrap_or(JsVal::Undefined);
                let snapshot = arr.borrow().clone();
                for (i, item) in snapshot.into_iter().enumerate() {
                    match self.call_value(
                        cb.clone(),
                        None,
                        vec![item.clone(), JsVal::Number(i as f64)],
                    )? {
                        Flow::Normal(v) if v.is_truthy() => return Ok(Some(Flow::Normal(item))),
                        Flow::Normal(_) => {}
                        other => return Ok(Some(other)),
                    }
                }
                Ok(Some(Flow::Normal(JsVal::Undefined)))
            }
            "some" => {
                let cb = args.first().cloned().unwrap_or(JsVal::Undefined);
                let snapshot = arr.borrow().clone();
                for (i, item) in snapshot.into_iter().enumerate() {
                    match self.call_value(cb.clone(), None, vec![item, JsVal::Number(i as f64)])? {
                        Flow::Normal(v) if v.is_truthy() => {
                            return Ok(Some(Flow::Normal(JsVal::Bool(true))));
                        }
                        Flow::Normal(_) => {}
                        other => return Ok(Some(other)),
                    }
                }
                Ok(Some(Flow::Normal(JsVal::Bool(false))))
            }
            "every" => {
                let cb = args.first().cloned().unwrap_or(JsVal::Undefined);
                let snapshot = arr.borrow().clone();
                for (i, item) in snapshot.into_iter().enumerate() {
                    match self.call_value(cb.clone(), None, vec![item, JsVal::Number(i as f64)])? {
                        Flow::Normal(v) if !v.is_truthy() => {
                            return Ok(Some(Flow::Normal(JsVal::Bool(false))));
                        }
                        Flow::Normal(_) => {}
                        other => return Ok(Some(other)),
                    }
                }
                Ok(Some(Flow::Normal(JsVal::Bool(true))))
            }
            "sort" => {
                if let Some(cmp) = args.first().filter(|v| !matches!(v, JsVal::Undefined)) {
                    let mut items = arr.borrow().clone();
                    // Insertion sort so comparator errors/throws propagate cleanly
                    for i in 1..items.len() {
                        let mut j = i;
                        while j > 0 {
                            let ord = match self.call_value(
                                cmp.clone(),
                                None,
                                vec![items[j - 1].clone(), items[j].clone()],
                            )? {
                                Flow::Normal(v) => v.to_number(),
                                other => return Ok(Some(other)),
                            };
                            if ord > 0.0 {
                                items.swap(j - 1, j);
                                j -= 1;
                            } else {
                                break;
                            }
                        }
                    }
                    *arr.borrow_mut() = items;
                } else {
                    arr.borrow_mut()
                        .sort_by_key(JsVal::to_js_string);
                }
                Ok(Some(Flow::Normal(JsVal::Array(Rc::clone(arr)))))
            }
            _ => Ok(None),
        }
    }

    // ---- Native Functions & Full PixPin/SwiftPin Host Dispatch ----

    fn call_native(&mut self, func: NativeFn, args: &[JsVal]) -> Result<Flow, ScriptError> {
        let arg = |i: usize| args.get(i).cloned().unwrap_or(JsVal::Undefined);
        let val = match func {
            NativeFn::NumberCtor => JsVal::Number(if args.is_empty() {
                0.0
            } else {
                arg(0).to_number()
            }),
            NativeFn::StringCtor => JsVal::String(if args.is_empty() {
                String::new()
            } else {
                arg(0).to_js_string()
            }),
            NativeFn::BooleanCtor => JsVal::Bool(arg(0).is_truthy()),
            NativeFn::ParseInt => {
                let s = arg(0).to_js_string();
                let t = s.trim();
                let explicit_radix = args.get(1).and_then(|v| {
                    let n = v.to_i32();
                    if (2..=36).contains(&n) {
                        Some(n as u32)
                    } else {
                        None
                    }
                });
                let (neg, rest) = if let Some(r) = t.strip_prefix('-') {
                    (true, r)
                } else if let Some(r) = t.strip_prefix('+') {
                    (false, r)
                } else {
                    (false, t)
                };
                let (radix, digits) = if let Some(r) = explicit_radix {
                    if r == 16 {
                        (
                            16,
                            rest.strip_prefix("0x")
                                .or_else(|| rest.strip_prefix("0X"))
                                .unwrap_or(rest),
                        )
                    } else {
                        (r, rest)
                    }
                } else if let Some(hex) =
                    rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X"))
                {
                    (16, hex)
                } else {
                    (10, rest)
                };
                let prefix: String = digits
                    .chars()
                    .take_while(|c| c.is_digit(radix))
                    .collect();
                if prefix.is_empty() {
                    JsVal::Number(f64::NAN)
                } else {
                    let v = i64::from_str_radix(&prefix, radix).unwrap_or(0) as f64;
                    JsVal::Number(if neg { -v } else { v })
                }
            }
            NativeFn::ParseFloat => {
                let s = arg(0).to_js_string();
                let t = s.trim();
                let mut end = 0;
                let bytes = t.as_bytes();
                let mut saw_dot = false;
                let mut saw_exp = false;
                if end < bytes.len() && (bytes[end] == b'+' || bytes[end] == b'-') {
                    end += 1;
                }
                while end < bytes.len() {
                    let b = bytes[end];
                    if b.is_ascii_digit() {
                        end += 1;
                    } else if b == b'.' && !saw_dot && !saw_exp {
                        saw_dot = true;
                        end += 1;
                    } else if (b == b'e' || b == b'E') && !saw_exp {
                        saw_exp = true;
                        end += 1;
                        if end < bytes.len() && (bytes[end] == b'+' || bytes[end] == b'-') {
                            end += 1;
                        }
                    } else {
                        break;
                    }
                }
                JsVal::Number(t[..end].parse::<f64>().unwrap_or(f64::NAN))
            }
            NativeFn::IsNaN => JsVal::Bool(arg(0).to_number().is_nan()),
            NativeFn::IsFinite => JsVal::Bool(arg(0).to_number().is_finite()),
            NativeFn::EncodeUriComponent => JsVal::String(percent_encode(&arg(0).to_js_string())),
            NativeFn::DecodeUriComponent => JsVal::String(percent_decode(&arg(0).to_js_string())),
            NativeFn::ErrorCtor => make_error_obj("Error", &arg(0).to_js_string()),

            // Math
            NativeFn::MathAbs => JsVal::Number(arg(0).to_number().abs()),
            NativeFn::MathFloor => JsVal::Number(arg(0).to_number().floor()),
            NativeFn::MathCeil => JsVal::Number(arg(0).to_number().ceil()),
            NativeFn::MathRound => JsVal::Number((arg(0).to_number() + 0.5).floor()),
            NativeFn::MathMin => {
                let mut best = f64::INFINITY;
                for a in args {
                    let n = a.to_number();
                    if n.is_nan() {
                        best = f64::NAN;
                        break;
                    }
                    if n < best {
                        best = n;
                    }
                }
                JsVal::Number(best)
            }
            NativeFn::MathMax => {
                let mut best = f64::NEG_INFINITY;
                for a in args {
                    let n = a.to_number();
                    if n.is_nan() {
                        best = f64::NAN;
                        break;
                    }
                    if n > best {
                        best = n;
                    }
                }
                JsVal::Number(best)
            }
            NativeFn::MathPow => JsVal::Number(arg(0).to_number().powf(arg(1).to_number())),
            NativeFn::MathSqrt => JsVal::Number(arg(0).to_number().sqrt()),
            NativeFn::MathSin => JsVal::Number(arg(0).to_number().sin()),
            NativeFn::MathCos => JsVal::Number(arg(0).to_number().cos()),
            NativeFn::MathTan => JsVal::Number(arg(0).to_number().tan()),
            NativeFn::MathTrunc => JsVal::Number(arg(0).to_number().trunc()),
            NativeFn::MathSign => {
                let n = arg(0).to_number();
                JsVal::Number(if n.is_nan() || n == 0.0 {
                    n
                } else if n > 0.0 {
                    1.0
                } else {
                    -1.0
                })
            }
            NativeFn::MathLog => JsVal::Number(arg(0).to_number().ln()),
            NativeFn::MathExp => JsVal::Number(arg(0).to_number().exp()),
            NativeFn::MathRandom => JsVal::Number(self.next_random()),

            // Date
            NativeFn::DateNow => JsVal::Number(Utc::now().timestamp_millis() as f64),
            NativeFn::DateCtor => {
                let ms = if args.is_empty() {
                    Utc::now().timestamp_millis()
                } else if let JsVal::String(s) = arg(0) {
                    chrono::DateTime::parse_from_rfc3339(&s)
                        .map(|d| d.timestamp_millis())
                        .unwrap_or_else(|_| Utc::now().timestamp_millis())
                } else {
                    arg(0).to_number().round() as i64
                };
                JsVal::Date(ms)
            }

            // JSON
            NativeFn::JsonParse => {
                let s = arg(0).to_js_string();
                let parsed: serde_json::Value = serde_json::from_str(&s)
                    .map_err(|e| ScriptError::Runtime(format!("JSON.parse error: {e}")))?;
                JsVal::from_json_value(parsed)
            }
            NativeFn::JsonStringify => {
                let Some(jv) = arg(0).to_json_value(0) else {
                    return Ok(Flow::Normal(JsVal::Undefined));
                };
                let pretty = args
                    .get(2)
                    .map(|v| v.to_u32() > 0 || matches!(v, JsVal::String(s) if !s.is_empty()))
                    .unwrap_or(false);
                let out = if pretty {
                    serde_json::to_string_pretty(&jv)
                } else {
                    serde_json::to_string(&jv)
                }
                .map_err(|e| ScriptError::Runtime(format!("JSON.stringify error: {e}")))?;
                JsVal::String(out)
            }

            // Object / Array statics
            NativeFn::ObjectKeys => {
                let keys = match arg(0) {
                    JsVal::Object(m) => m.borrow().keys().cloned().map(JsVal::String).collect(),
                    JsVal::Array(a) => (0..a.borrow().len())
                        .map(|i| JsVal::String(i.to_string()))
                        .collect(),
                    JsVal::Rect(_) => ["x", "y", "width", "height"]
                        .into_iter()
                        .map(|s| JsVal::String(s.into()))
                        .collect(),
                    _ => Vec::new(),
                };
                JsVal::Array(Rc::new(RefCell::new(keys)))
            }
            NativeFn::ObjectValues => {
                let vals = match arg(0) {
                    JsVal::Object(m) => m.borrow().values().cloned().collect(),
                    JsVal::Array(a) => a.borrow().clone(),
                    JsVal::Rect(r) => vec![
                        JsVal::Number(r.x as f64),
                        JsVal::Number(r.y as f64),
                        JsVal::Number(r.width as f64),
                        JsVal::Number(r.height as f64),
                    ],
                    _ => Vec::new(),
                };
                JsVal::Array(Rc::new(RefCell::new(vals)))
            }
            NativeFn::ObjectEntries => {
                let entries = match arg(0) {
                    JsVal::Object(m) => m
                        .borrow()
                        .iter()
                        .map(|(k, v)| {
                            JsVal::Array(Rc::new(RefCell::new(vec![
                                JsVal::String(k.clone()),
                                v.clone(),
                            ])))
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                JsVal::Array(Rc::new(RefCell::new(entries)))
            }
            NativeFn::ObjectAssign => {
                let target = arg(0);
                if let JsVal::Object(ref map) = target {
                    for src in args.iter().skip(1) {
                        if let JsVal::Object(sm) = src {
                            let mut dst = map.borrow_mut();
                            for (k, v) in sm.borrow().iter() {
                                dst.insert(k.clone(), v.clone());
                            }
                        }
                    }
                }
                target
            }
            NativeFn::ArrayIsArray => JsVal::Bool(matches!(arg(0), JsVal::Array(_))),

            // Console
            NativeFn::ConsoleLog | NativeFn::ConsoleWarn | NativeFn::ConsoleError => {
                let msg = args
                    .iter()
                    .map(JsVal::to_js_string)
                    .collect::<Vec<_>>()
                    .join(" ");
                self.console_logs.push(msg);
                JsVal::Undefined
            }

            // ================================================================
            // PixPin / SwiftPin Global Host API (All 35+ §7.5 Methods)
            // ================================================================
            NativeFn::PixGenRect => {
                let rect = PhysicalRect::new(
                    arg(0).to_i32(),
                    arg(1).to_i32(),
                    arg(2).to_u32(),
                    arg(3).to_u32(),
                );
                JsVal::Rect(rect)
            }
            NativeFn::PixGenRectUnderCursor => {
                let w = arg(0).to_u32();
                let h = arg(1).to_u32();
                let cur = self.host.get_cursor_pos();
                let rect = PhysicalRect::new(
                    cur.x.saturating_sub((w / 2) as i32),
                    cur.y.saturating_sub((h / 2) as i32),
                    w,
                    h,
                );
                JsVal::Rect(rect)
            }
            NativeFn::PixGetSpRect => {
                let sp = parse_special_rect(&arg(0))?;
                JsVal::Rect(self.host.get_special_rect(sp))
            }
            NativeFn::PixScreenShot => {
                let action = if args.is_empty() || arg(0).is_nullish() {
                    ShotAction::Edit
                } else {
                    parse_shot_action(&arg(0))?
                };
                self.host.screen_shot(action);
                JsVal::Undefined
            }
            NativeFn::PixScreenShotAndEdit => {
                self.host.screen_shot(ShotAction::Edit);
                JsVal::Undefined
            }
            NativeFn::PixScreenShotAndCopy => {
                self.host.screen_shot(ShotAction::Copy);
                JsVal::Undefined
            }
            NativeFn::PixScreenShotAndPin => {
                self.host.screen_shot(ShotAction::Pin);
                JsVal::Undefined
            }
            NativeFn::PixScreenShotAndCopyOcr => {
                self.host.screen_shot(ShotAction::CopyOcrText);
                JsVal::Undefined
            }
            NativeFn::PixOpenCustomScreenShot => {
                self.host.open_custom_screenshot();
                JsVal::Undefined
            }
            NativeFn::PixSetScreenShotRect => {
                let rect = if args.len() == 1 {
                    parse_rect(&arg(0))?
                } else {
                    PhysicalRect::new(
                        arg(0).to_i32(),
                        arg(1).to_i32(),
                        arg(2).to_u32(),
                        arg(3).to_u32(),
                    )
                };
                self.host.set_screenshot_rect(rect);
                JsVal::Undefined
            }
            NativeFn::PixSetScreenShotRectRadius => {
                let ratio = arg(0).to_number();
                if ratio.is_finite() && ratio > 0.0 {
                    self.host.set_screenshot_aspect_ratio(ratio);
                }
                JsVal::Undefined
            }
            NativeFn::PixSwitchScreenshotMode => {
                self.host.switch_screenshot_mode();
                JsVal::Undefined
            }
            NativeFn::PixDirectScreenShot => {
                let rect = parse_rect(&arg(0))?;
                let action = if args.len() >= 2 && !arg(1).is_nullish() {
                    parse_shot_action(&arg(1))?
                } else {
                    ShotAction::Edit
                };
                self.host.direct_screenshot(rect, action, None);
                JsVal::Undefined
            }
            NativeFn::PixDirectScreenShotSpRect => {
                let sp = parse_special_rect(&arg(0))?;
                let action = if args.len() >= 2 && !arg(1).is_nullish() {
                    parse_shot_action(&arg(1))?
                } else {
                    ShotAction::Edit
                };
                self.host.direct_screenshot_special(sp, action);
                JsVal::Undefined
            }
            NativeFn::PixDirectScreenShotAndSaveTo => {
                let rect = parse_rect(&arg(0))?;
                let path = PathBuf::from(arg(1).to_js_string());
                self.host
                    .direct_screenshot(rect, ShotAction::Save, Some(path));
                JsVal::Undefined
            }
            NativeFn::PixDelayScreenShot => {
                // delayScreenShot(sec, hasPos, x, y, hasSize, w, h, radius, ratio)
                let secs = arg(0).to_number().max(0.0) as f32;
                let has_pos = arg(1).is_truthy();
                let x = arg(2).to_i32();
                let y = arg(3).to_i32();
                let has_size = arg(4).is_truthy();
                let w = arg(5).to_u32();
                let h = arg(6).to_u32();
                let radius = args.get(7).and_then(|v| {
                    let n = v.to_number();
                    if n.is_finite() && n >= 0.0 {
                        Some(n.round().min(100.0) as u8)
                    } else {
                        None
                    }
                });
                let ratio = args.get(8).and_then(|v| {
                    let n = v.to_number();
                    if n.is_finite() && n > 0.0 {
                        Some(n)
                    } else {
                        None
                    }
                });
                let rect = if has_pos || has_size {
                    Some(PhysicalRect::new(
                        if has_pos { x } else { 0 },
                        if has_pos { y } else { 0 },
                        if has_size { w } else { 0 },
                        if has_size { h } else { 0 },
                    ))
                } else {
                    None
                };
                self.host.delay_screenshot(secs, rect, radius, ratio, false);
                JsVal::Undefined
            }
            NativeFn::PixDelayScreenShotWithTips => {
                let secs = arg(0).to_number().max(0.0) as f32;
                let rect = if args.len() >= 2 && !arg(1).is_nullish() {
                    Some(parse_rect(&arg(1))?)
                } else {
                    None
                };
                self.host.delay_screenshot(secs, rect, None, None, true);
                JsVal::Undefined
            }
            NativeFn::PixLongScreenShot => {
                let rect = if args.is_empty() || arg(0).is_nullish() {
                    None
                } else {
                    Some(parse_rect(&arg(0))?)
                };
                self.host.long_screenshot(rect, false);
                JsVal::Undefined
            }
            NativeFn::PixOpenLongScreenShot => {
                let rect = parse_optional_xywh_or_rect(args)?;
                self.host.long_screenshot(rect, true);
                JsVal::Undefined
            }
            NativeFn::PixGifScreenShot => {
                let rect = if args.is_empty() || arg(0).is_nullish() {
                    None
                } else {
                    Some(parse_rect(&arg(0))?)
                };
                self.host.gif_screenshot(rect, false);
                JsVal::Undefined
            }
            NativeFn::PixOpenGifScreenShot => {
                let rect = parse_optional_xywh_or_rect(args)?;
                self.host.gif_screenshot(rect, true);
                JsVal::Undefined
            }
            NativeFn::PixGifShotPause => {
                self.host.gif_shot_pause();
                JsVal::Undefined
            }
            NativeFn::PixHasLongShotWidget => JsVal::Bool(self.host.has_long_shot_widget()),
            NativeFn::PixPinFromClipBoard => {
                self.host.pin_from_clipboard();
                JsVal::Undefined
            }
            NativeFn::PixPinFromFiles => {
                let files = match arg(0) {
                    JsVal::Array(arr) => arr
                        .borrow()
                        .iter()
                        .map(|v| PathBuf::from(v.to_js_string()))
                        .collect(),
                    JsVal::String(s) if !s.is_empty() => vec![PathBuf::from(s)],
                    _ => Vec::new(),
                };
                self.host.pin_from_files(files);
                JsVal::Undefined
            }
            NativeFn::PixPinSelectedFile => {
                self.host.pin_selected_file();
                JsVal::Undefined
            }
            NativeFn::PixRestoreLastClosedPin => {
                self.host.restore_last_closed_pin();
                JsVal::Undefined
            }
            NativeFn::PixCloseAllPin => {
                self.host.close_all_pins();
                JsVal::Undefined
            }
            NativeFn::PixDestroyAllPin => {
                self.host.destroy_all_pins();
                JsVal::Undefined
            }
            NativeFn::PixHideOrShowAllPin => {
                self.host.hide_or_show_all_pins();
                JsVal::Undefined
            }
            NativeFn::PixIsAllPinHide => JsVal::Bool(self.host.is_all_pins_hidden()),
            NativeFn::PixHideOrShowPinsExceptSelected => {
                self.host.hide_or_show_pins_except_selected();
                JsVal::Undefined
            }
            NativeFn::PixSwitchPinGroup => {
                self.host.switch_pin_group();
                JsVal::Undefined
            }
            NativeFn::PixTrigMousePenetration => {
                self.host.trigger_mouse_penetration();
                JsVal::Undefined
            }
            NativeFn::PixSetAllPinToRoiMode => {
                self.host.set_all_pins_roi_mode(true);
                JsVal::Undefined
            }
            NativeFn::PixUnsetAllPinToRoiMode => {
                self.host.set_all_pins_roi_mode(false);
                JsVal::Undefined
            }
            NativeFn::PixSaveAllPinImageTo => {
                let folder = arg(0).to_js_string();
                self.host
                    .save_all_pin_images(if folder.is_empty() {
                        None
                    } else {
                        Some(PathBuf::from(folder))
                    });
                JsVal::Undefined
            }
            NativeFn::PixSaveAllPinImageWithDialog => {
                self.host.save_all_pin_images(None);
                JsVal::Undefined
            }
            NativeFn::PixTranslateClipboard => {
                self.host.translate_clipboard();
                JsVal::Undefined
            }
            NativeFn::PixDisableShortcuts => {
                self.host.set_disable_shortcuts(arg(0).is_truthy());
                JsVal::Undefined
            }
            NativeFn::PixIsDisableShortcuts => JsVal::Bool(self.host.is_disable_shortcuts()),
            NativeFn::PixMoveCursorBy => {
                self.host.move_cursor_by(arg(0).to_i32(), arg(1).to_i32());
                JsVal::Undefined
            }
            NativeFn::PixToggleWindowTopmostUnderMouse => {
                self.host.toggle_window_topmost_under_mouse();
                JsVal::Undefined
            }
            NativeFn::PixOpenConfigurationWindow => {
                self.host.open_configuration_window();
                JsVal::Undefined
            }
            NativeFn::PixOpenDoc => {
                self.host.open_documentation();
                JsVal::Undefined
            }
            NativeFn::PixRunSystem => {
                let cmd = arg(0).to_js_string();
                self.host.run_system_async(&cmd).map_err(ScriptError::Host)?;
                JsVal::Undefined
            }
            NativeFn::PixRunSystemSync => {
                let cmd = arg(0).to_js_string();
                let timeout_secs = args
                    .get(1)
                    .map(|v| v.to_u32() as u64)
                    .filter(|&s| s > 0)
                    .unwrap_or(30);
                let (code, output, error) = self
                    .host
                    .run_system_sync(&cmd, timeout_secs)
                    .map_err(ScriptError::Host)?;
                let mut res = BTreeMap::new();
                res.insert("code".into(), JsVal::Number(code as f64));
                res.insert("output".into(), JsVal::String(output));
                res.insert("error".into(), JsVal::String(error));
                JsVal::Object(Rc::new(RefCell::new(res)))
            }
            NativeFn::PixQuit => {
                self.host.quit();
                JsVal::Undefined
            }
        };
        Ok(Flow::Normal(val))
    }
}

// ============================================================================
// Property Access, Operators, String Methods & Host Argument Parsers
// ============================================================================

fn get_property(obj: &JsVal, key: &str) -> Result<JsVal, ScriptError> {
    match obj {
        JsVal::Undefined | JsVal::Null => Err(ScriptError::TypeError(format!(
            "cannot read property '{key}' of {}",
            obj.to_js_string()
        ))),
        JsVal::Object(map) => Ok(map
            .borrow()
            .get(key)
            .cloned()
            .unwrap_or(JsVal::Undefined)),
        JsVal::Array(arr) => {
            if key == "length" {
                return Ok(JsVal::Number(arr.borrow().len() as f64));
            }
            if let Ok(idx) = key.parse::<usize>() {
                return Ok(arr.borrow().get(idx).cloned().unwrap_or(JsVal::Undefined));
            }
            Ok(JsVal::Undefined)
        }
        JsVal::String(s) => {
            if key == "length" {
                return Ok(JsVal::Number(s.chars().count() as f64));
            }
            if let Ok(idx) = key.parse::<usize>() {
                return Ok(s
                    .chars()
                    .nth(idx)
                    .map(|c| JsVal::String(c.to_string()))
                    .unwrap_or(JsVal::Undefined));
            }
            Ok(JsVal::Undefined)
        }
        JsVal::Rect(r) => Ok(match key {
            "x" | "left" => JsVal::Number(r.x as f64),
            "y" | "top" => JsVal::Number(r.y as f64),
            "width" | "w" => JsVal::Number(r.width as f64),
            "height" | "h" => JsVal::Number(r.height as f64),
            "right" => JsVal::Number(r.right() as f64),
            "bottom" => JsVal::Number(r.bottom() as f64),
            _ => JsVal::Undefined,
        }),
        _ => Ok(JsVal::Undefined),
    }
}

fn eval_binary(op: BinOp, left: JsVal, right: JsVal) -> Result<JsVal, ScriptError> {
    match op {
        BinOp::Add => {
            if matches!(left, JsVal::String(_)) || matches!(right, JsVal::String(_)) {
                Ok(JsVal::String(format!(
                    "{}{}",
                    left.to_js_string(),
                    right.to_js_string()
                )))
            } else {
                Ok(JsVal::Number(left.to_number() + right.to_number()))
            }
        }
        BinOp::Sub => Ok(JsVal::Number(left.to_number() - right.to_number())),
        BinOp::Mul => Ok(JsVal::Number(left.to_number() * right.to_number())),
        BinOp::Div => Ok(JsVal::Number(left.to_number() / right.to_number())),
        BinOp::Rem => Ok(JsVal::Number(left.to_number() % right.to_number())),
        BinOp::Pow => Ok(JsVal::Number(left.to_number().powf(right.to_number()))),
        BinOp::StrictEq => Ok(JsVal::Bool(left.strict_eq(&right))),
        BinOp::StrictNe => Ok(JsVal::Bool(!left.strict_eq(&right))),
        BinOp::Eq => Ok(JsVal::Bool(left.loose_eq(&right))),
        BinOp::Ne => Ok(JsVal::Bool(!left.loose_eq(&right))),
        BinOp::Lt => Ok(JsVal::Bool(match (&left, &right) {
            (JsVal::String(a), JsVal::String(b)) => a < b,
            _ => left.to_number() < right.to_number(),
        })),
        BinOp::Le => Ok(JsVal::Bool(match (&left, &right) {
            (JsVal::String(a), JsVal::String(b)) => a <= b,
            _ => left.to_number() <= right.to_number(),
        })),
        BinOp::Gt => Ok(JsVal::Bool(match (&left, &right) {
            (JsVal::String(a), JsVal::String(b)) => a > b,
            _ => left.to_number() > right.to_number(),
        })),
        BinOp::Ge => Ok(JsVal::Bool(match (&left, &right) {
            (JsVal::String(a), JsVal::String(b)) => a >= b,
            _ => left.to_number() >= right.to_number(),
        })),
        BinOp::In => {
            let key = left.to_js_string();
            let found = match right {
                JsVal::Object(m) => m.borrow().contains_key(&key),
                JsVal::Array(a) => key.parse::<usize>().is_ok_and(|i| i < a.borrow().len()),
                JsVal::Rect(_) => matches!(
                    key.as_str(),
                    "x" | "y" | "width" | "height" | "w" | "h" | "left" | "top" | "right" | "bottom"
                ),
                _ => false,
            };
            Ok(JsVal::Bool(found))
        }
        BinOp::BitOr => Ok(JsVal::Number((left.to_i32() | right.to_i32()) as f64)),
        BinOp::BitXor => Ok(JsVal::Number((left.to_i32() ^ right.to_i32()) as f64)),
        BinOp::BitAnd => Ok(JsVal::Number((left.to_i32() & right.to_i32()) as f64)),
        BinOp::Shl => Ok(JsVal::Number(
            left.to_i32().wrapping_shl(right.to_u32() & 0x1F) as f64,
        )),
        BinOp::Shr => Ok(JsVal::Number(
            left.to_i32().wrapping_shr(right.to_u32() & 0x1F) as f64,
        )),
        BinOp::UShr => Ok(JsVal::Number(
            (left.to_i32() as u32).wrapping_shr(right.to_u32() & 0x1F) as f64,
        )),
    }
}

fn eval_string_method(s: &str, method: &str, args: &[JsVal]) -> Result<Option<JsVal>, ScriptError> {
    let arg = |i: usize| args.get(i).cloned().unwrap_or(JsVal::Undefined);
    let out = match method {
        "trim" => JsVal::String(s.trim().to_string()),
        "trimStart" | "trimLeft" => JsVal::String(s.trim_start().to_string()),
        "trimEnd" | "trimRight" => JsVal::String(s.trim_end().to_string()),
        "toLowerCase" => JsVal::String(s.to_lowercase()),
        "toUpperCase" => JsVal::String(s.to_uppercase()),
        "includes" => JsVal::Bool(s.contains(&arg(0).to_js_string())),
        "startsWith" => JsVal::Bool(s.starts_with(&arg(0).to_js_string())),
        "endsWith" => JsVal::Bool(s.ends_with(&arg(0).to_js_string())),
        "indexOf" => {
            let needle = arg(0).to_js_string();
            let pos = s
                .find(&needle)
                .map(|byte_idx| s[..byte_idx].chars().count() as f64)
                .unwrap_or(-1.0);
            JsVal::Number(pos)
        }
        "lastIndexOf" => {
            let needle = arg(0).to_js_string();
            let pos = s
                .rfind(&needle)
                .map(|byte_idx| s[..byte_idx].chars().count() as f64)
                .unwrap_or(-1.0);
            JsVal::Number(pos)
        }
        "slice" => {
            let chars: Vec<char> = s.chars().collect();
            let len = chars.len() as i32;
            let start = normalize_slice_index(args.first(), 0, len);
            let end = normalize_slice_index(args.get(1), len, len);
            let sub: String = if start < end {
                chars[start..end].iter().collect()
            } else {
                String::new()
            };
            JsVal::String(sub)
        }
        "substring" => {
            let chars: Vec<char> = s.chars().collect();
            let len = chars.len() as i32;
            let a = args.first().map(JsVal::to_i32).unwrap_or(0).clamp(0, len) as usize;
            let b = args.get(1).map(JsVal::to_i32).unwrap_or(len).clamp(0, len) as usize;
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            JsVal::String(chars[lo..hi].iter().collect())
        }
        "split" => {
            let sep = arg(0).to_js_string();
            let parts: Vec<JsVal> = if args.is_empty() || matches!(arg(0), JsVal::Undefined) {
                vec![JsVal::String(s.to_string())]
            } else if sep.is_empty() {
                s.chars().map(|c| JsVal::String(c.to_string())).collect()
            } else {
                s.split(&sep).map(|p| JsVal::String(p.to_string())).collect()
            };
            JsVal::Array(Rc::new(RefCell::new(parts)))
        }
        "replace" => {
            let from = arg(0).to_js_string();
            let to = arg(1).to_js_string();
            JsVal::String(s.replacen(&from, &to, 1))
        }
        "replaceAll" => {
            let from = arg(0).to_js_string();
            let to = arg(1).to_js_string();
            JsVal::String(s.replace(&from, &to))
        }
        "repeat" => {
            let n = arg(0).to_u32().min(100_000) as usize;
            JsVal::String(s.repeat(n))
        }
        "padStart" => {
            let target_len = arg(0).to_u32() as usize;
            let pad = if args.len() >= 2 && !matches!(arg(1), JsVal::Undefined) {
                arg(1).to_js_string()
            } else {
                " ".into()
            };
            JsVal::String(pad_string(s, target_len, &pad, true))
        }
        "padEnd" => {
            let target_len = arg(0).to_u32() as usize;
            let pad = if args.len() >= 2 && !matches!(arg(1), JsVal::Undefined) {
                arg(1).to_js_string()
            } else {
                " ".into()
            };
            JsVal::String(pad_string(s, target_len, &pad, false))
        }
        "charAt" => {
            let idx = arg(0).to_u32() as usize;
            JsVal::String(s.chars().nth(idx).map(|c| c.to_string()).unwrap_or_default())
        }
        "charCodeAt" => {
            let idx = arg(0).to_u32() as usize;
            JsVal::Number(
                s.chars()
                    .nth(idx)
                    .map(|c| c as u32 as f64)
                    .unwrap_or(f64::NAN),
            )
        }
        _ => return Ok(None),
    };
    Ok(Some(out))
}

fn pad_string(s: &str, target_len: usize, pad: &str, start: bool) -> String {
    let cur_len = s.chars().count();
    if cur_len >= target_len || pad.is_empty() {
        return s.to_string();
    }
    let need = target_len - cur_len;
    let fill: String = pad.chars().cycle().take(need).collect();
    if start {
        format!("{fill}{s}")
    } else {
        format!("{s}{fill}")
    }
}

fn normalize_slice_index(arg: Option<&JsVal>, default: i32, len: i32) -> usize {
    let idx = match arg {
        None | Some(JsVal::Undefined) => default,
        Some(v) => v.to_i32(),
    };
    let resolved = if idx < 0 {
        (len + idx).max(0)
    } else {
        idx.min(len)
    };
    resolved.max(0) as usize
}

fn make_error_obj(name: &str, msg: &str) -> JsVal {
    let mut map = BTreeMap::new();
    map.insert("name".into(), JsVal::String(name.into()));
    map.insert("message".into(), JsVal::String(msg.into()));
    JsVal::Object(Rc::new(RefCell::new(map)))
}

fn parse_rect(val: &JsVal) -> Result<PhysicalRect, ScriptError> {
    match val {
        JsVal::Rect(r) => Ok(*r),
        JsVal::Object(map) => {
            let b = map.borrow();
            let x = b.get("x").or_else(|| b.get("left")).map(JsVal::to_i32).unwrap_or(0);
            let y = b.get("y").or_else(|| b.get("top")).map(JsVal::to_i32).unwrap_or(0);
            let w = b.get("width").or_else(|| b.get("w")).map(JsVal::to_u32).unwrap_or(0);
            let h = b.get("height").or_else(|| b.get("h")).map(JsVal::to_u32).unwrap_or(0);
            Ok(PhysicalRect::new(x, y, w, h))
        }
        JsVal::Array(arr) => {
            let b = arr.borrow();
            if b.len() >= 4 {
                Ok(PhysicalRect::new(
                    b[0].to_i32(),
                    b[1].to_i32(),
                    b[2].to_u32(),
                    b[3].to_u32(),
                ))
            } else {
                Err(ScriptError::TypeError(
                    "rect array must contain [x, y, width, height]".into(),
                ))
            }
        }
        _ => Err(ScriptError::TypeError(format!(
            "expected Rect object, got '{}'",
            val.to_js_string()
        ))),
    }
}

fn parse_optional_xywh_or_rect(args: &[JsVal]) -> Result<Option<PhysicalRect>, ScriptError> {
    if args.is_empty() || args[0].is_nullish() {
        return Ok(None);
    }
    if args.len() == 1 {
        return Ok(Some(parse_rect(&args[0])?));
    }
    if args.len() >= 4 {
        return Ok(Some(PhysicalRect::new(
            args[0].to_i32(),
            args[1].to_i32(),
            args[2].to_u32(),
            args[3].to_u32(),
        )));
    }
    Err(ScriptError::TypeError(
        "expected either (rect) or (x, y, width, height)".into(),
    ))
}

fn parse_special_rect(val: &JsVal) -> Result<SpecialRect, ScriptError> {
    match val {
        JsVal::Number(n) => match n.round() as i32 {
            0 => Ok(SpecialRect::ScreenUnderMouse),
            1 => Ok(SpecialRect::AllScreen),
            2 => Ok(SpecialRect::WindowUnderMouse),
            3 => Ok(SpecialRect::ActiveWindow),
            4 => Ok(SpecialRect::LastShotRect),
            other => Err(ScriptError::TypeError(format!(
                "unknown PixConst special rect code {other}"
            ))),
        },
        JsVal::String(s) => match s.as_str() {
            "SpRectScreenUnderMouse" | "ScreenUnderMouse" => Ok(SpecialRect::ScreenUnderMouse),
            "SpRectAllScreen" | "AllScreen" => Ok(SpecialRect::AllScreen),
            "SpRectWindowUnderMouse" | "WindowUnderMouse" => Ok(SpecialRect::WindowUnderMouse),
            "SpRectActiveWindow" | "ActiveWindow" => Ok(SpecialRect::ActiveWindow),
            "SpRectLastShotRect" | "LastShotRect" => Ok(SpecialRect::LastShotRect),
            _ => Err(ScriptError::TypeError(format!(
                "unknown PixConst special rect '{s}'"
            ))),
        },
        _ => Err(ScriptError::TypeError(
            "expected PixConst.SpRect* constant".into(),
        )),
    }
}

fn parse_shot_action(val: &JsVal) -> Result<ShotAction, ScriptError> {
    let action = match val {
        JsVal::Number(n) => match n.round() as i32 {
            0 => Ok(ShotAction::Edit),
            1 => Ok(ShotAction::Copy),
            2 => Ok(ShotAction::Pin),
            3 => Ok(ShotAction::Save),
            4 => Ok(ShotAction::QuickSave),
            5 => Ok(ShotAction::CopyOcrText),
            6 => Ok(ShotAction::Translate),
            7 => Ok(ShotAction::OcrTable),
            8 => Ok(ShotAction::OcrDocument),
            9 => Ok(ShotAction::LatexRecognition),
            10 => Ok(ShotAction::LongShot),
            11 => Ok(ShotAction::GifShot),
            12 => Ok(ShotAction::WinRoi),
            13 => Ok(ShotAction::Print),
            14 => Ok(ShotAction::CopyQrCodeText),
            15 => Ok(ShotAction::AirDrop),
            16 => Ok(ShotAction::ImageEdit),
            17 => Ok(ShotAction::Close),
            other => Err(ScriptError::TypeError(format!(
                "unknown ShotAction code {other}"
            ))),
        },
        JsVal::String(s) => match s.as_str() {
            "Edit" => Ok(ShotAction::Edit),
            "Copy" => Ok(ShotAction::Copy),
            "Pin" => Ok(ShotAction::Pin),
            "Save" => Ok(ShotAction::Save),
            "QuickSave" => Ok(ShotAction::QuickSave),
            "CopyOcrText" => Ok(ShotAction::CopyOcrText),
            "Translate" => Ok(ShotAction::Translate),
            "OcrTable" => Ok(ShotAction::OcrTable),
            "OcrDocument" => Ok(ShotAction::OcrDocument),
            "LatexRecognition" => Ok(ShotAction::LatexRecognition),
            "LongShot" => Ok(ShotAction::LongShot),
            "GifShot" => Ok(ShotAction::GifShot),
            "WinRoi" => Ok(ShotAction::WinRoi),
            "Print" => Ok(ShotAction::Print),
            "CopyQRCodeText" | "CopyQrCodeText" => Ok(ShotAction::CopyQrCodeText),
            "AirDrop" => Ok(ShotAction::AirDrop),
            "ImageEdit" => Ok(ShotAction::ImageEdit),
            "Close" => Ok(ShotAction::Close),
            _ => Err(ScriptError::TypeError(format!("unknown ShotAction '{s}'"))),
        },
        _ => Err(ScriptError::TypeError(
            "expected ShotAction.* constant".into(),
        )),
    }?;
    if action == ShotAction::AirDrop {
        return Err(ScriptError::Host("此 Windows 版本的点影不支持 AirDrop 传输".into()));
    }
    Ok(action)
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::PhysicalPoint;

    #[derive(Default)]
    struct MockHost {
        cursor: PhysicalPoint,
        calls: Vec<String>,
        all_hidden: bool,
        shortcuts_disabled: bool,
        has_long_widget: bool,
    }

    impl ScriptHost for MockHost {
        fn get_cursor_pos(&mut self) -> PhysicalPoint {
            self.cursor
        }
        fn get_special_rect(&mut self, sp: SpecialRect) -> PhysicalRect {
            self.calls.push(format!("getSpRect:{sp:?}"));
            match sp {
                SpecialRect::AllScreen => PhysicalRect::new(0, 0, 3840, 2160),
                SpecialRect::ActiveWindow => PhysicalRect::new(100, 50, 1280, 720),
                _ => PhysicalRect::new(10, 20, 800, 600),
            }
        }
        fn set_screenshot_rect(&mut self, rect: PhysicalRect) {
            self.calls.push(format!("setRect:{},{},{},{}", rect.x, rect.y, rect.width, rect.height));
        }
        fn set_screenshot_aspect_ratio(&mut self, ratio: f64) {
            self.calls.push(format!("setRatio:{ratio:.2}"));
        }
        fn switch_screenshot_mode(&mut self) {
            self.calls.push("switchMode".into());
        }
        fn screen_shot(&mut self, action: ShotAction) {
            self.calls.push(format!("screenShot:{action:?}"));
        }
        fn open_custom_screenshot(&mut self) {
            self.calls.push("openCustom".into());
        }
        fn direct_screenshot(&mut self, rect: PhysicalRect, action: ShotAction, save_path: Option<PathBuf>) {
            self.calls.push(format!(
                "direct:{},{},{},{}:{action:?}:{}",
                rect.x,
                rect.y,
                rect.width,
                rect.height,
                save_path.map(|p| p.display().to_string()).unwrap_or_default()
            ));
        }
        fn direct_screenshot_special(&mut self, sp: SpecialRect, action: ShotAction) {
            self.calls.push(format!("directSp:{sp:?}:{action:?}"));
        }
        fn delay_screenshot(
            &mut self,
            secs: f32,
            rect: Option<PhysicalRect>,
            radius: Option<u8>,
            ratio: Option<f64>,
            show_tips: bool,
        ) {
            self.calls.push(format!(
                "delay:{secs}:{rect:?}:{radius:?}:{ratio:?}:{show_tips}"
            ));
        }
        fn long_screenshot(&mut self, rect: Option<PhysicalRect>, auto_open_widget: bool) {
            self.calls.push(format!("long:{rect:?}:{auto_open_widget}"));
        }
        fn gif_screenshot(&mut self, rect: Option<PhysicalRect>, auto_open_widget: bool) {
            self.calls.push(format!("gif:{rect:?}:{auto_open_widget}"));
        }
        fn gif_shot_pause(&mut self) {
            self.calls.push("gifPause".into());
        }
        fn has_long_shot_widget(&mut self) -> bool {
            self.has_long_widget
        }
        fn pin_from_clipboard(&mut self) {
            self.calls.push("pinClipboard".into());
        }
        fn pin_from_files(&mut self, files: Vec<PathBuf>) {
            self.calls.push(format!("pinFiles:{}", files.len()));
        }
        fn pin_selected_file(&mut self) {
            self.calls.push("pinSelectedFile".into());
        }
        fn restore_last_closed_pin(&mut self) {
            self.calls.push("restorePin".into());
        }
        fn close_all_pins(&mut self) {
            self.calls.push("closeAllPin".into());
        }
        fn destroy_all_pins(&mut self) {
            self.calls.push("destroyAllPin".into());
        }
        fn hide_or_show_all_pins(&mut self) {
            self.all_hidden = !self.all_hidden;
            self.calls.push("hideOrShowAllPin".into());
        }
        fn is_all_pins_hidden(&mut self) -> bool {
            self.all_hidden
        }
        fn hide_or_show_pins_except_selected(&mut self) {
            self.calls.push("hideExceptSelected".into());
        }
        fn switch_pin_group(&mut self) {
            self.calls.push("switchPinGroup".into());
        }
        fn trigger_mouse_penetration(&mut self) {
            self.calls.push("trigPenetration".into());
        }
        fn set_all_pins_roi_mode(&mut self, enabled: bool) {
            self.calls.push(format!("roiMode:{enabled}"));
        }
        fn save_all_pin_images(&mut self, folder: Option<PathBuf>) {
            self.calls.push(format!(
                "saveAllPins:{}",
                folder.map(|p| p.display().to_string()).unwrap_or_else(|| "DIALOG".into())
            ));
        }
        fn translate_clipboard(&mut self) {
            self.calls.push("translateClipboard".into());
        }
        fn set_disable_shortcuts(&mut self, disabled: bool) {
            self.shortcuts_disabled = disabled;
            self.calls.push(format!("disableShortcuts:{disabled}"));
        }
        fn is_disable_shortcuts(&mut self) -> bool {
            self.shortcuts_disabled
        }
        fn move_cursor_by(&mut self, dx: i32, dy: i32) {
            self.cursor = self.cursor.offset(dx, dy);
            self.calls.push(format!("moveCursor:{dx},{dy}"));
        }
        fn toggle_window_topmost_under_mouse(&mut self) {
            self.calls.push("toggleTopmost".into());
        }
        fn open_configuration_window(&mut self) {
            self.calls.push("openConfig".into());
        }
        fn open_documentation(&mut self) {
            self.calls.push("openDoc".into());
        }
        fn run_system_async(&mut self, cmd: &str) -> Result<(), String> {
            self.calls.push(format!("runSystem:{cmd}"));
            Ok(())
        }
        fn run_system_sync(&mut self, cmd: &str, timeout_secs: u64) -> Result<(i32, String, String), String> {
            self.calls.push(format!("runSystemSync:{cmd}:{timeout_secs}"));
            Ok((0, format!("ok:{cmd}"), String::new()))
        }
        fn quit(&mut self) {
            self.calls.push("quit".into());
        }
    }

    #[test]
    fn js_closures_arrows_templates_try_catch_and_builtins() {
        let mut engine = ScriptEngine::new();
        let mut host = MockHost::default();

        let code = r#"
            const makeAdder = (base) => {
                let total = base;
                return (delta = 1) => {
                    total += delta;
                    return total;
                };
            };
            const add = makeAdder(10);
            add(5);
            const sum = add();

            const nums = [1, 2, 3, 4, 5];
            const doubledEven = nums.filter(x => x % 2 === 0).map(x => x * 2);
            const fallback = null ?? "swiftpin";
            const label = sum > 15 ? `sum=${sum}-${fallback.toUpperCase()}` : "small";

            let caught = "";
            try {
                throw "boom";
            } catch (e) {
                caught = `err:${e}`;
            }

            const parsed = JSON.parse('{"a": 42, "b": "hi"}');
            `${label}|${doubledEven.join(",")}|${caught}|${parsed.a}|${Math.max(3, 9)}|${typeof sum}`;
        "#;

        let res = engine.eval(code, &mut host).unwrap();
        assert_eq!(
            res,
            ScriptValue::String("sum=16-SWIFTPIN|4,8|err:boom|42|9|number".into())
        );

        // Persistent environment across eval() invocations!
        let persisted = engine.eval("add(4)", &mut host).unwrap();
        assert_eq!(persisted, ScriptValue::Number(20.0));
    }

    #[test]
    fn every_default_shortcut_dispatches_its_configured_operation() {
        let mut engine = ScriptEngine::new();
        let mut host = MockHost::default();
        for entry in core_types::config::ShortcutsAndActionsSettings::default().actions {
            let expected = match entry.id.as_str() {
                "screenshot" | "capture_prtsc" => "screenShot:Edit",
                "custom_delay_shot" => "openCustom",
                "shot_and_copy" => "screenShot:Copy",
                "pin_clipboard" => "pinClipboard",
                "restore_pin" => "restorePin",
                "switch_pin_group" => "switchPinGroup",
                "close_all_pins" => "closeAllPin",
                "toggle_hide_all_pins" => "hideOrShowAllPin",
                "toggle_hide_other_pins" => "hideExceptSelected",
                "pin_selected_file" => "pinSelectedFile",
                "toggle_click_through" => "trigPenetration",
                "disable_hotkeys" => "disableShortcuts:true",
                "toggle_record" => "gif:None:false",
                "pause_record" => "gifPause",
                other => panic!("missing dispatch expectation for {other}"),
            };
            engine.eval(&entry.script_code, &mut host).unwrap();
            assert_eq!(host.calls, [expected], "{}", entry.id);
            host.calls.clear();
        }
        assert!(engine.eval("swiftpin.screenShot(ShotAction.AirDrop)", &mut host).is_err());
        assert!(host.calls.is_empty());
    }

    #[test]
    fn settings_examples_execute_the_described_actions() {
        let mut engine = ScriptEngine::new();
        let mut host = MockHost::default();
        for (_, _, code) in crate::settings_ui::SCRIPT_EXAMPLES {
            engine.eval(code, &mut host).unwrap();
        }
        assert_eq!(host.calls, [
            "directSp:ActiveWindow:Copy",
            "delay:3:None:None:None:true",
            "screenShot:Pin",
        ]);
    }

    #[test]
    fn pixpin_and_swiftpin_apis_dispatch_all_methods() {
        let mut engine = ScriptEngine::new();
        let mut host = MockHost {
            cursor: PhysicalPoint::new(500, 400),
            has_long_widget: true,
            ..Default::default()
        };

        let script = r#"
            const r1 = pixpin.genRect(10, 20, 300, 200);
            const r2 = swiftpin.genRectUnderCursor(100, 80);
            const sp = pixpin.getSpRect(PixConst.SpRectActiveWindow);
            pixpin.screenShot(ShotAction.CopyOcrText);
            pixpin.screenShotAndEdit();
            pixpin.screenShotAndCopy();
            pixpin.screenShotAndPin();
            pixpin.screenShotAndCopyOcr();
            pixpin.openCustomScreenShot();
            pixpin.setScreenShotRect(1, 2, 3, 4);
            pixpin.setScreenShotRectRadius(1.5);
            pixpin.switchScreenshotMode();
            pixpin.directScreenShot(r1, ShotAction.Pin);
            pixpin.directScreenShotSpRect(PixConst.SpRectAllScreen, ShotAction.Copy);
            pixpin.directScreenShotAndSaveTo(r2, "C:\\temp\\out.png");
            pixpin.delayScreenShot(3, true, 10, 20, true, 400, 300, 8, 1.33);
            pixpin.delayScreenShotWithTips(2, sp);
            pixpin.longScreenShot(r1);
            pixpin.openLongScreenShot(5, 6, 700, 800);
            pixpin.gifScreenShot(r2);
            pixpin.openGifScreenShot(1, 2, 320, 240);
            pixpin.gifShotPause();
            const hasLong = pixpin.hasLongShotWidget();
            pixpin.pinFromClipBoard();
            pixpin.pinFromFiles(["a.png", "b.png"]);
            pixpin.pinSelectedFile();
            pixpin.restoreLastClosedPin();
            pixpin.closeAllPin();
            pixpin.destoryAllPin();
            swiftpin.destroyAllPin();
            pixpin.hideOrShowAllPin();
            const hidden = pixpin.isAllPinHide();
            pixpin.hideOrShowPinsExceptSelected();
            pixpin.switchPinGroup();
            pixpin.trigMousePenetration();
            pixpin.setAllPinToRoiMode();
            pixpin.unsetAllPinToRoiMode();
            pixpin.saveAllPinImageTo("C:\\pins");
            pixpin.saveAllPinImageWithDialog();
            pixpin.translateClipboard();
            pixpin.disableShortcuts(true);
            const dis = pixpin.isDisableShortcuts();
            pixpin.moveCursorBy(10, -5);
            pixpin.toggleWindowTopmostUnderMouse();
            pixpin.openConfigurationWindow();
            pixpin.openDoc();
            pixpin.runSystem("notepad");
            const syncOut = pixpin.runSystemSync("echo hello");
            pixpin.quit();
            ({ hasLong, hidden, dis, code: syncOut.code, output: syncOut.output, r2x: r2.x, r2y: r2.y });
        "#;

        let val = engine.eval(script, &mut host).unwrap();
        let ScriptValue::Object(map) = val else {
            panic!("expected object result, got {val:?}");
        };
        assert_eq!(map.get("hasLong"), Some(&ScriptValue::Bool(true)));
        assert_eq!(map.get("hidden"), Some(&ScriptValue::Bool(true)));
        assert_eq!(map.get("dis"), Some(&ScriptValue::Bool(true)));
        assert_eq!(map.get("code"), Some(&ScriptValue::Number(0.0)));
        assert_eq!(
            map.get("output"),
            Some(&ScriptValue::String("ok:echo hello".into()))
        );
        assert_eq!(map.get("r2x"), Some(&ScriptValue::Number(450.0)));
        assert_eq!(map.get("r2y"), Some(&ScriptValue::Number(360.0)));
        assert!(host.calls.iter().any(|c| c == "directSp:AllScreen:Copy"));
        assert!(host.calls.iter().any(|c| c == "toggleTopmost"));
        assert!(host.calls.iter().any(|c| c == "quit"));
    }

    #[test]
    fn infinite_loop_triggers_timeout_guard() {
        let mut engine = ScriptEngine::new();
        engine.set_max_steps(500);
        let mut host = MockHost::default();
        let err = engine.eval("while (true) {}", &mut host).unwrap_err();
        assert!(matches!(err, ScriptError::Timeout(_)));
    }

    #[test]
    fn eval_file_with_utf8_bom_destructuring_for_of_switch_and_date() {
        let mut engine = ScriptEngine::new();
        let mut host = MockHost::default();
        let path = std::env::temp_dir().join(format!(
            "swiftpin_script_test_{}.js",
            uuid::Uuid::new_v4().simple()
        ));
        let js = "\u{FEFF}const { x, width } = pixpin.genRect(12, 34, 560, 420);\n\
                  let acc = 0;\n\
                  for (const n of [1, 2, 3, 4]) { if (n === 2) continue; acc += n; }\n\
                  let tag = '';\n\
                  switch (acc) { case 8: tag = 'eight'; break; default: tag = 'other'; }\n\
                  const d = new Date(1700000000000);\n\
                  `${x}:${width}:${tag}:${d.getTime()}`;";
        std::fs::write(&path, js).unwrap();
        let val = engine.eval_file(&path, &mut host).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(val, ScriptValue::String("12:560:eight:1700000000000".into()));
    }
}
