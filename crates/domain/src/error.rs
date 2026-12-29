use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Input = 2,
    Fetch = 3,
    Calc = 4,
    Store = 5,
    Busy = 6,
    Cancelled = 7,
}

#[derive(Clone, Debug)]
pub struct Error {
    pub kind: Kind,
    pub code: &'static str,
    pub message: String,
}
pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn new(kind: Kind, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind,
            code,
            message: message.into(),
        }
    }
    pub fn input(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(Kind::Input, code, message)
    }
    pub fn calc(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(Kind::Calc, code, message)
    }
    pub fn fetch(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(Kind::Fetch, code, message)
    }
    pub fn store(code: &'static str, message: impl Into<String>) -> Self {
        Self::new(Kind::Store, code, message)
    }
    pub fn exit_code(&self) -> i32 {
        self.kind as i32
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}
impl std::error::Error for Error {}

/// 外部のエラー型を分類付きのエラーへ変換する。
pub trait Context<T> {
    fn or_input(self, message: &str) -> Result<T>;
    fn or_store(self, message: &str) -> Result<T>;
}
impl<T, E: fmt::Display> Context<T> for std::result::Result<T, E> {
    fn or_input(self, message: &str) -> Result<T> {
        self.map_err(|e| Error::input("INPUT", format!("{message}: {e}")))
    }
    fn or_store(self, message: &str) -> Result<T> {
        self.map_err(|e| Error::store("STORE", format!("{message}: {e}")))
    }
}
