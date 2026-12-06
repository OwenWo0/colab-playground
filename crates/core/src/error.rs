use std::collections::BTreeMap;
use std::fmt;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ErrorKind {
    NotInstalled,
    AuthRequired,
    NotEntitled,
    CapacityRefused,
    AcceleratorUnavailable,
    AllocationTimeout,
    SshBusy,
    SessionGone,
    ConnectionLost,
    ExecTimeout,
    PortInUse,
    PortReserved,
    InvalidInput,
    NoActiveAccount,
    ActiveAccountNotAdopted,
    AccountNotActive,
    AccountNotFound,
    KeyringUnavailable,
    AddInProgress,
    LegacyTokenPresent,
    LoginCancelled,
    LoginInvalidCode,
    LoginVerificationFailed,
    Cancelled,
    Unsupported,
    WslUnavailable,
    CommandTooLong,
    SessionLimitReached,
    ExtensionNotDue,
    HasAutoStop,
    Busy,
    ProvisionExhausted,
    OrphanSuspected,
    ManifestInvalid,
    PluginExists,
    PluginNotFound,
    PluginRunFailed,
    DriveNotConnected,
    CodeFailed,
    GitFailed,
    InstallFailed,
    Http,
    HttpUnavailable,
    RateLimited,
    Parse,
    Io,
    Timeout,
    UnsupportedCliVersion,
    UpdateUnverified,
    UpdateUnavailable,
    Other,
}

impl ErrorKind {
    pub fn as_str(self) -> &'static str {
        serde::Serialize::serialize(&self, VariantName).unwrap_or("other")
    }

    pub fn default_next_step(self) -> NextStep {
        use ErrorKind as K;
        match self {
            K::NotInstalled => NextStep::InstallCli,
            K::AuthRequired | K::LoginVerificationFailed | K::LegacyTokenPresent => {
                NextStep::SignInAgain
            }
            K::LoginInvalidCode | K::LoginCancelled | K::AddInProgress | K::DriveNotConnected => {
                NextStep::TryAgain
            }
            K::NotEntitled
            | K::ProvisionExhausted
            | K::AllocationTimeout
            | K::AcceleratorUnavailable => NextStep::ChooseOtherAccelerator,
            K::CapacityRefused
            | K::ConnectionLost
            | K::ExecTimeout
            | K::Busy
            | K::Timeout
            | K::RateLimited => NextStep::RetryLater,
            K::SshBusy => NextStep::CloseOtherConnection,
            K::SessionGone | K::AccountNotFound | K::PluginNotFound => NextStep::Refresh,
            K::PortInUse | K::PortReserved => NextStep::ChooseOtherPort,
            K::InvalidInput | K::ManifestInvalid => NextStep::CheckInput,
            K::NoActiveAccount | K::ActiveAccountNotAdopted => NextStep::AddAccount,
            K::AccountNotActive => NextStep::SwitchAccount,
            K::KeyringUnavailable => NextStep::UnlockKeyring,
            K::SessionLimitReached => NextStep::StopASession,
            K::OrphanSuspected => NextStep::ReviewRuntimes,
            K::WslUnavailable => NextStep::InstallWsl,
            K::UnsupportedCliVersion => NextStep::UpdateApp,
            K::InstallFailed | K::PluginRunFailed | K::CodeFailed => NextStep::ViewLog,
            K::Http | K::HttpUnavailable | K::GitFailed => NextStep::CheckNetwork,
            // For the update kinds another attempt would fetch the same files; the app offers
            // what is left itself.
            K::PluginExists | K::Cancelled | K::UpdateUnverified | K::UpdateUnavailable => {
                NextStep::None
            }
            // Asking again helps only once less time is left, and the program that asked, not
            // the person who reads the message, decides when that is.
            K::ExtensionNotDue => NextStep::None,
            // The auto-stop that is there is moved by an extension, which the program asks for.
            K::HasAutoStop => NextStep::None,
            K::Unsupported | K::CommandTooLong | K::Parse | K::Io | K::Other => {
                NextStep::ReportProblem
            }
        }
    }

    pub fn from_str_lossy(s: &str) -> ErrorKind {
        serde_json::from_value(serde_json::Value::String(s.to_owned())).unwrap_or(ErrorKind::Other)
    }
}

struct VariantName;

type NoName = serde::de::value::Error;
type Unnamed = serde::ser::Impossible<&'static str, NoName>;

fn no_name<T>() -> Result<T, NoName> {
    Err(serde::ser::Error::custom("not a unit variant"))
}

macro_rules! refuse {
    ($($method:ident($($arg:ty),*) -> $ok:ty;)*) => {
        $(fn $method(self, $(_: $arg),*) -> Result<$ok, NoName> {
            no_name()
        })*
    };
}

impl serde::Serializer for VariantName {
    type Ok = &'static str;
    type Error = NoName;
    type SerializeSeq = Unnamed;
    type SerializeTuple = Unnamed;
    type SerializeTupleStruct = Unnamed;
    type SerializeTupleVariant = Unnamed;
    type SerializeMap = Unnamed;
    type SerializeStruct = Unnamed;
    type SerializeStructVariant = Unnamed;

    fn serialize_unit_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
    ) -> Result<&'static str, NoName> {
        Ok(variant)
    }

    refuse! {
        serialize_bool(bool) -> &'static str;
        serialize_i8(i8) -> &'static str;
        serialize_i16(i16) -> &'static str;
        serialize_i32(i32) -> &'static str;
        serialize_i64(i64) -> &'static str;
        serialize_u8(u8) -> &'static str;
        serialize_u16(u16) -> &'static str;
        serialize_u32(u32) -> &'static str;
        serialize_u64(u64) -> &'static str;
        serialize_f32(f32) -> &'static str;
        serialize_f64(f64) -> &'static str;
        serialize_char(char) -> &'static str;
        serialize_str(&str) -> &'static str;
        serialize_bytes(&[u8]) -> &'static str;
        serialize_none() -> &'static str;
        serialize_unit() -> &'static str;
        serialize_unit_struct(&'static str) -> &'static str;
        serialize_seq(Option<usize>) -> Unnamed;
        serialize_tuple(usize) -> Unnamed;
        serialize_tuple_struct(&'static str, usize) -> Unnamed;
        serialize_tuple_variant(&'static str, u32, &'static str, usize) -> Unnamed;
        serialize_map(Option<usize>) -> Unnamed;
        serialize_struct(&'static str, usize) -> Unnamed;
        serialize_struct_variant(&'static str, u32, &'static str, usize) -> Unnamed;
    }

    fn serialize_some<T: ?Sized + serde::Serialize>(self, _: &T) -> Result<&'static str, NoName> {
        no_name()
    }

    fn serialize_newtype_struct<T: ?Sized + serde::Serialize>(
        self,
        _: &'static str,
        _: &T,
    ) -> Result<&'static str, NoName> {
        no_name()
    }

    fn serialize_newtype_variant<T: ?Sized + serde::Serialize>(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: &T,
    ) -> Result<&'static str, NoName> {
        no_name()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum NextStep {
    None,
    TryAgain,
    RetryLater,
    SwitchAccount,
    AddAccount,
    SignInAgain,
    UnlockKeyring,
    ChooseOtherAccelerator,
    StopASession,
    ChooseOtherPort,
    CloseOtherConnection,
    InstallCli,
    InstallWsl,
    UpdateApp,
    CheckInput,
    CheckNetwork,
    Refresh,
    ReviewRuntimes,
    ViewLog,
    ReportProblem,
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, thiserror::Error)]
pub struct Error {
    pub kind: ErrorKind,
    pub params: BTreeMap<String, String>,
    pub detail: String,
    pub next_step: NextStep,
}

impl Error {
    pub fn new(kind: ErrorKind) -> Self {
        Error {
            kind,
            params: BTreeMap::new(),
            detail: String::new(),
            next_step: kind.default_next_step(),
        }
    }

    pub fn with(mut self, key: &str, value: impl ToString) -> Self {
        self.params.insert(key.to_owned(), value.to_string());
        self
    }

    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = detail.into();
        self
    }

    pub fn next(mut self, step: NextStep) -> Self {
        self.next_step = step;
        self
    }

    pub fn with_kind(mut self, kind: ErrorKind) -> Self {
        self.kind = kind;
        self.next_step = kind.default_next_step();
        self
    }

    pub fn invalid(field: &str, detail: impl Into<String>) -> Self {
        Error::new(ErrorKind::InvalidInput)
            .with("field", field)
            .detail(detail)
    }

    pub fn cancelled() -> Self {
        Error::new(ErrorKind::Cancelled)
    }

    pub fn param(&self, key: &str) -> Option<&str> {
        self.params.get(key).map(String::as_str)
    }

    pub fn is(&self, kind: ErrorKind) -> bool {
        self.kind == kind
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.kind)?;
        if !self.params.is_empty() {
            let parts: Vec<String> = self
                .params
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            write!(f, " ({})", parts.join(", "))?;
        }
        if !self.detail.is_empty() {
            write!(f, ": {}", self.detail)?;
        }
        Ok(())
    }
}

impl From<ErrorKind> for Error {
    fn from(kind: ErrorKind) -> Self {
        Error::new(kind)
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::new(ErrorKind::Io).detail(e.to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::new(ErrorKind::Parse).detail(e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_round_trips_through_strings() {
        for kind in [
            ErrorKind::NotEntitled,
            ErrorKind::SshBusy,
            ErrorKind::LoginInvalidCode,
            ErrorKind::AllocationTimeout,
            ErrorKind::ExtensionNotDue,
            ErrorKind::HasAutoStop,
        ] {
            assert_eq!(ErrorKind::from_str_lossy(kind.as_str()), kind);
        }
        assert_eq!(ErrorKind::ExtensionNotDue.as_str(), "extension_not_due");
        assert_eq!(ErrorKind::HasAutoStop.as_str(), "has_auto_stop");
        assert_eq!(
            ErrorKind::AcceleratorUnavailable.as_str(),
            "accelerator_unavailable"
        );
        assert_eq!(ErrorKind::from_str_lossy("nope"), ErrorKind::Other);
        assert_eq!(
            ErrorKind::ActiveAccountNotAdopted.as_str(),
            "active_account_not_adopted"
        );
        assert_eq!(ErrorKind::Io.as_str(), "io");
        assert!(serde::Serialize::serialize("io", VariantName).is_err());
    }

    #[test]
    fn errors_carry_a_next_step() {
        assert_eq!(
            Error::new(ErrorKind::NotEntitled).next_step,
            NextStep::ChooseOtherAccelerator
        );
        assert_eq!(
            Error::new(ErrorKind::AccountNotActive).next_step,
            NextStep::SwitchAccount
        );
        assert_eq!(
            Error::new(ErrorKind::NotInstalled).next_step,
            NextStep::InstallCli
        );
        let e = Error::new(ErrorKind::Other).next(NextStep::RetryLater);
        assert_eq!(e.next_step, NextStep::RetryLater);
        assert_eq!(
            e.with_kind(ErrorKind::AuthRequired).next_step,
            NextStep::SignInAgain
        );
        let json = serde_json::to_value(Error::new(ErrorKind::SshBusy)).unwrap();
        assert_eq!(json["next_step"], "close_other_connection");
        assert_eq!(json["kind"], "ssh_busy");
        for kind in [
            ErrorKind::UnsupportedCliVersion,
            ErrorKind::SessionLimitReached,
            ErrorKind::Busy,
        ] {
            assert_eq!(serde_json::to_value(kind).unwrap(), kind.as_str());
        }
    }

    #[test]
    fn display_includes_params_and_detail() {
        let e = Error::new(ErrorKind::PortInUse)
            .with("port", 8000)
            .detail("bind failed");
        assert_eq!(e.to_string(), "port_in_use (port=8000): bind failed");
        assert_eq!(e.param("port"), Some("8000"));
    }
}
