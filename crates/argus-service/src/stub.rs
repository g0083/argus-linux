//! Non-Windows stub for `argus-service`.
//!
//! The Windows privileged helper service, IFEO Task Manager replacement, and
//! kernel sensor driver are Windows-only features. On Linux, Argus operates
//! directly via `/proc` and `/sys` (and future polkit/D-Bus adapters).

use std::borrow::Cow;
use std::fmt;
use std::time::Duration;

use argus_core::actions::{ActionError, IoPriority, MemoryPriority, Priority};
use argus_core::rules::{ProcessRule, RuleStats};
use argus_core::services::{ServiceAction, StartType};
use argus_core::ProcessBirthMs;
use serde::{Deserialize, Serialize};

pub const SERVICE_NAME: &str = if cfg!(debug_assertions) {
    "ArgusPrivilegedDev"
} else {
    "ArgusPrivileged"
};

pub const MAX_SENSOR_POLL: Duration = Duration::from_secs(30);

pub fn is_own_service(name: &str) -> bool {
    name.eq_ignore_ascii_case("ArgusPrivileged") || name.eq_ignore_ascii_case("ArgusPrivilegedDev")
}

pub fn run_mode() -> Option<i32> {
    None
}

pub fn find_handle_lockers(_paths: Vec<String>) -> argus_core::handles::HandleReport {
    argus_core::handles::HandleReport::default()
}

pub fn disk_details(index: u32) -> argus_core::hardware::disk_details::DiskDetails {
    argus_core::hardware::disk_details::DiskDetails {
        index,
        ..Default::default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UnsafeReason {
    Writable,
    Owner,
    ReparsePoint,
    Permissions,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Damage {
    Directory,
    Owner,
    Image,
    OwnerAndImage,
}

impl Damage {
    pub fn log(self) -> &'static str {
        match self {
            Self::Directory => "service folder missing",
            Self::Owner => "authorization record missing or unreadable",
            Self::Image => "registered image missing",
            Self::OwnerAndImage => "registered image and authorization record missing",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ServiceIssue {
    Busy,
    UnsafePath {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<UnsafeReason>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<u32>,
    },
    OtherOwner,
    Incompatible,
    ForeignService,
    TaskManagerActive,
    TaskManagerConflict,
    TaskManagerFollow,
    AdminOutdated,
    DamagedOwner,
    TaskRejected,
    Canceled,
    Timeout,
    StartDenied {
        path: String,
    },
    Damaged {
        damage: Damage,
        other_owner: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<u32>,
    },
    Os {
        code: u32,
    },
    Text {
        message: String,
    },
}

impl ServiceIssue {
    pub fn diagnostic(&self) -> Cow<'static, str> {
        match self {
            Self::Busy => "service management already in progress".into(),
            Self::UnsafePath { .. } => "unsafe path".into(),
            Self::OtherOwner => "service owned by another account".into(),
            Self::Incompatible => "incompatible protocol".into(),
            Self::ForeignService => "foreign service".into(),
            Self::TaskManagerActive => "task manager active".into(),
            Self::TaskManagerConflict => "task manager conflict".into(),
            Self::TaskManagerFollow => "task manager follow".into(),
            Self::AdminOutdated => "admin outdated".into(),
            Self::DamagedOwner => "damaged owner".into(),
            Self::TaskRejected => "task rejected".into(),
            Self::Canceled => "canceled".into(),
            Self::Timeout => "timeout".into(),
            Self::StartDenied { .. } => "start denied".into(),
            Self::Damaged { damage, .. } => damage.log().into(),
            Self::Os { code } => argus_core::diagnostics::code(*code).into(),
            Self::Text { message } => argus_core::diagnostics::failure(message),
        }
    }
}

pub fn issue_for_path(code: u32, _path: Option<String>) -> ServiceIssue {
    ServiceIssue::Os { code }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ServiceState {
    #[default]
    NotInstalled,
    Running,
    Stopped,
    StartPending,
    StopPending,
    Broken,
    DeletePending,
    Unavailable,
}

impl ServiceState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotInstalled => "notInstalled",
            Self::Running => "running",
            Self::Stopped => "stopped",
            Self::StartPending => "startPending",
            Self::StopPending => "stopPending",
            Self::Broken => "broken",
            Self::DeletePending => "deletePending",
            Self::Unavailable => "unavailable",
        }
    }
}

impl fmt::Display for ServiceState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RepairAction {
    Update,
    Repair,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ServiceStatus {
    pub state: ServiceState,
    pub authorized: bool,
    pub version: Option<String>,
    pub error: Option<ServiceIssue>,
    pub incompatible: bool,
    pub damage: Option<Damage>,
    pub repair: Option<RepairAction>,
    #[serde(skip)]
    pub other_owner_flag: bool,
}

impl ServiceStatus {
    pub fn other_owner(&self) -> bool {
        self.other_owner_flag
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ManageServiceAction {
    Install,
    Update,
    Start,
    Uninstall,
    Repair,
}

impl ManageServiceAction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Install => "install",
            Self::Update => "update",
            Self::Start => "start",
            Self::Uninstall => "uninstall",
            Self::Repair => "repair",
        }
    }

    pub fn parse(action: &str) -> Option<Self> {
        match action {
            "install" => Some(Self::Install),
            "update" => Some(Self::Update),
            "start" => Some(Self::Start),
            "uninstall" => Some(Self::Uninstall),
            "repair" => Some(Self::Repair),
            _ => None,
        }
    }
}

pub fn status() -> Result<ServiceStatus, ServiceIssue> {
    Ok(ServiceStatus {
        state: ServiceState::Unavailable,
        ..ServiceStatus::default()
    })
}

pub fn manage(_action: ManageServiceAction) -> Result<ServiceStatus, ServiceIssue> {
    Err(ServiceIssue::Text {
        message: "Privileged service is not available on Linux.".into(),
    })
}

pub fn status_issue(status: &ServiceStatus) -> Option<Cow<'static, str>> {
    match status.error.as_ref()? {
        ServiceIssue::OtherOwner => None,
        issue => Some(issue.diagnostic()),
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ServiceDiagnostics {
    pub pid: u32,
    pub created: u64,
    pub entries: Vec<argus_core::diagnostics::CapturedFailure>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkFrame {
    pub epoch: String,
    pub elapsed_us: u64,
    pub counters: Vec<(u32, u64, u64, u64, u64)>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
pub enum Operation {
    Ping,
    RestoreTaskManager,
    NetworkSnapshot,
    SensorSnapshot {},
    DiskSnapshot {},
    DiskDetails {
        index: u32,
    },
    FindHandles {
        paths: Vec<String>,
    },
    ApplyRule {
        pid: u32,
        create_time: ProcessBirthMs,
        priority: Option<Priority>,
        efficiency: Option<bool>,
    },
    Terminate {
        pid: u32,
        create_time: ProcessBirthMs,
    },
    Priority {
        pid: u32,
        create_time: ProcessBirthMs,
        priority: Priority,
    },
    Efficiency {
        pid: u32,
        create_time: ProcessBirthMs,
        on: bool,
    },
    IoPriority {
        pid: u32,
        create_time: ProcessBirthMs,
        priority: IoPriority,
    },
    MemoryPriority {
        pid: u32,
        create_time: ProcessBirthMs,
        priority: MemoryPriority,
    },
    Suspend {
        pid: u32,
        create_time: ProcessBirthMs,
        suspend: bool,
    },
    ControlService {
        name: String,
        action: ServiceAction,
    },
    ServiceStartType {
        name: String,
        start_type: StartType,
    },
    DeleteService {
        name: String,
    },
    ServiceStartTypeRegistry {
        name: String,
        start_type: StartType,
    },
    CloseConnection {
        local_address: String,
        local_port: u16,
        remote_address: String,
        remote_port: u16,
    },
}

impl Operation {
    pub fn validate(&self) -> Result<(), ActionError> {
        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum Reply {
    Pong {
        version: String,
        protocol: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        diagnostics: Option<ServiceDiagnostics>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sensor_driver_version: Option<u32>,
    },
    Done,
    Network(Option<NetworkFrame>),
    DiskDetails(Box<argus_core::hardware::disk_details::DiskDetails>),
    Sensors(Box<argus_core::hardware::CpuSensors>),
    Handles(argus_core::handles::HandleReport),
    Priority(Priority),
    Error(ActionError),
    ProtocolMismatch {
        protocol: u32,
    },
}

pub trait RpcOperation {
    type Output;
    fn into_operation(self) -> Operation;
    fn parse_reply(reply: Reply) -> Result<Self::Output, u32>;
}

pub enum Routed {
    Absent,
    Outdated,
    Replied(Box<Reply>),
}

pub fn request(_operation: Operation) -> Result<Option<Reply>, ServiceIssue> {
    Ok(None)
}

pub fn route(_operation: Operation) -> Result<Routed, ServiceIssue> {
    Ok(Routed::Absent)
}

#[derive(Default)]
pub struct RuleRunner;

impl RuleRunner {
    pub fn inactive() -> Self {
        Self
    }

    pub fn spawn(_elevated: bool) -> Self {
        Self
    }

    pub fn set_rules(&self, _rules: Vec<ProcessRule>) {}

    pub fn observe(&self, _processes: &[argus_core::ProcessRow]) {}

    pub fn stats(&self) -> std::collections::HashMap<String, RuleStats> {
        std::collections::HashMap::new()
    }
}

#[derive(Default)]
pub struct NetworkClient;

#[derive(Default)]
pub struct SensorClient;

#[derive(Default)]
pub struct DiskClient;

pub mod driver {
    use super::{ServiceIssue, UnsafeReason};
    use serde::{Deserialize, Serialize};
    use std::borrow::Cow;

    pub const SUPPORTED: bool = false;

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub enum ForeignDriverReason {
        ServiceType,
        DriverPath,
        ThirdPartyLocation,
        VersionIdentity,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(tag = "kind", rename_all = "camelCase")]
    pub enum DriverError {
        Unsupported,
        ServiceRequired,
        Download,
        PackageInvalid,
        SignatureInvalid,
        ForeignDriver {
            #[serde(default, skip_serializing_if = "Option::is_none")]
            reason: Option<ForeignDriverReason>,
        },
        NotReady,
        UnsafeDriverPath {
            #[serde(default, skip_serializing_if = "Option::is_none")]
            reason: Option<UnsafeReason>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            item: Option<bool>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            path: Option<String>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            code: Option<u32>,
        },
        WritableDriverStore,
        UnsafeSetupPath,
        LegacyLayout,
        DeviceDisabled,
        MissingDriverImage {
            #[serde(default, skip_serializing_if = "Option::is_none")]
            path: Option<String>,
        },
        Cancelled,
        StartTimeout,
        DriverInUse {
            code: u32,
        },
        Reboot {
            code: Option<u32>,
        },
        Service {
            issue: ServiceIssue,
        },
        Text {
            message: String,
        },
    }

    impl DriverError {
        pub fn replaceable(&self) -> bool {
            false
        }

        pub fn diagnostic(&self) -> Cow<'static, str> {
            match self {
                Self::Unsupported => "kernel sensor driver unsupported on Linux".into(),
                Self::Service { issue } => issue.diagnostic(),
                Self::Text { message } => argus_core::diagnostics::failure(message),
                _ => "kernel sensor driver unavailable".into(),
            }
        }
    }

    pub fn ensure_ready(_replace: bool) -> Result<(), DriverError> {
        Err(DriverError::Unsupported)
    }

    pub fn diagnostic_status() -> String {
        "unsupported (Linux)".into()
    }
}

pub use driver::{DriverError, ForeignDriverReason};

pub mod admin {
    use super::ServiceIssue;
    use serde::{Deserialize, Serialize};
    use std::borrow::Cow;
    use std::path::{Path, PathBuf};

    pub const FALLBACK: &str = "--argus-admin-fallback";
    pub const STANDARD_ONCE: &str = "--argus-standard-once";
    pub const STARTED: &str = "--argus-admin-started";
    pub const HANDOFF: &str = "--argus-admin-handoff";

    pub fn configure_support(_release: bool) {}
    pub fn supported() -> bool {
        false
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(tag = "kind", rename_all = "camelCase")]
    pub enum AdminError {
        Development,
        Busy,
        Outdated,
        StandardAccount,
        Fallback,
        RevokedRestartFailed,
        Service { issue: ServiceIssue },
        Text { message: String },
    }

    impl AdminError {
        pub fn diagnostic(&self) -> Cow<'static, str> {
            match self {
                Self::Development => "administrator authorization unavailable".into(),
                Self::Busy => "administrator authorization already in progress".into(),
                Self::Outdated => "administrator authorization outdated".into(),
                Self::StandardAccount => "administrator account required".into(),
                Self::Fallback => "administrator launch fell back to standard token".into(),
                Self::RevokedRestartFailed => "administrator restart failed".into(),
                Self::Service { issue } => issue.diagnostic(),
                Self::Text { .. } => "external error".into(),
            }
        }
    }

    #[derive(Debug, Clone, Default, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    pub struct Status {
        pub supported: bool,
        pub enabled: bool,
        pub ready: bool,
        pub elevated: bool,
        pub eligible: bool,
        pub error: Option<AdminError>,
    }

    pub struct Prepared;

    impl Prepared {
        pub fn commit(self) -> Result<(), ServiceIssue> {
            Err(ServiceIssue::Text {
                message: "administrator authorization unavailable on Linux".into(),
            })
        }
    }

    pub fn prepare(
        _id: &str,
        _args: &[String],
        _elevated: bool,
    ) -> Result<Prepared, ServiceIssue> {
        Err(ServiceIssue::Text {
            message: "administrator authorization unavailable on Linux".into(),
        })
    }

    pub fn acknowledge(_args: &[String]) {}
    pub fn handoff_args() -> Vec<String> {
        Vec::new()
    }
    pub fn trusted_handoff(_id: &str, _args: &[String]) -> bool {
        false
    }
    pub fn is_copy(_path: &Path, _id: &str) -> bool {
        false
    }
    pub fn source(_id: &str) -> Option<PathBuf> {
        None
    }
    pub fn launcher(_id: &str) -> Option<PathBuf> {
        None
    }
    pub fn launcher_arguments(_id: &str) -> String {
        String::new()
    }
    pub fn enabled(_id: &str) -> bool {
        false
    }
    pub fn eligible() -> bool {
        false
    }
    pub fn can_drop_elevation() -> Result<bool, ServiceIssue> {
        Ok(false)
    }
    pub fn status(_id: &str) -> Status {
        Status {
            elevated: argus_core::privilege::is_elevated(),
            ..Status::default()
        }
    }
    pub fn follow_layout(_id: &str) {}
    pub fn manage(_id: &str, _enable: bool) -> Result<Status, AdminError> {
        Err(AdminError::Development)
    }
    pub fn run_mode(_id: &str) -> Option<i32> {
        None
    }
    pub fn launcher_mode() -> Option<i32> {
        None
    }
}

pub use admin::AdminError;

pub mod taskmgr {
    use super::ServiceIssue;
    use serde::{Deserialize, Serialize};
    use std::borrow::Cow;
    use std::fmt;

    pub type Assets = (&'static [u8], &'static [u8]);
    pub use TaskmgrError as Error;

    pub fn is_interface_copy(_path: &std::path::Path) -> bool {
        false
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub enum TaskmgrState {
        #[default]
        Disabled,
        Enabled,
        RecoveryNeeded,
        Conflict,
        Revoked,
    }

    impl TaskmgrState {
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Disabled => "disabled",
                Self::Enabled => "enabled",
                Self::RecoveryNeeded => "recoveryNeeded",
                Self::Conflict => "conflict",
                Self::Revoked => "revoked",
            }
        }
    }

    impl fmt::Display for TaskmgrState {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(self.as_str())
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub enum ManageTaskmgrAction {
        Enable,
        Restore,
    }

    impl ManageTaskmgrAction {
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Enable => "enable",
                Self::Restore => "restore",
            }
        }

        pub fn parse(action: &str) -> Option<Self> {
            match action {
                "enable" => Some(Self::Enable),
                "restore" => Some(Self::Restore),
                _ => None,
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub enum ConflictKind {
        Conflict,
        Modified,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(tag = "kind", rename_all = "camelCase")]
    pub enum ConflictDebugger {
        Empty,
        Value { value: String },
        NonText,
    }

    #[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct ConflictFound {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub debugger: Option<ConflictDebugger>,
        pub use_filter: bool,
        pub subkey_count: u32,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub subkeys: Vec<String>,
    }

    #[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(tag = "kind", rename_all = "camelCase")]
    pub enum TaskmgrDetail {
        #[default]
        Native,
        Revoked,
        NeedsService,
        ServiceDamaged,
        ServiceRemoved,
        Enabled,
        EnabledOlder {
            version: String,
        },
        Interrupted,
        RecordMissing,
        UnsafeRecovery,
        DevBuild,
        OtherAccount,
        Conflict {
            reason: ConflictKind,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            found: Option<ConflictFound>,
        },
        Service {
            issue: ServiceIssue,
        },
        Text {
            message: String,
        },
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub enum Cause {
        Blocked,
        Permissions,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub enum Step {
        Check,
        Prepare,
        ProbeLeftover,
        ProbeFiles,
        ProbeStart,
        ProbeBypass,
        ProbeCleanup,
        Interface,
        Commit,
        Restore,
        Helper,
    }

    pub mod registry {
        use serde::{Deserialize, Serialize};

        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "camelCase")]
        pub enum Call {
            Open,
            Create,
            Query,
            Set,
            Delete,
            Enum,
        }

        impl Call {
            pub const fn name(self) -> &'static str {
                match self {
                    Self::Open => "open",
                    Self::Create => "create",
                    Self::Query => "query",
                    Self::Set => "set",
                    Self::Delete => "delete",
                    Self::Enum => "enum",
                }
            }
        }
    }

    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(tag = "kind", rename_all = "camelCase")]
    pub enum TaskmgrError {
        InvalidDirectory,
        LauncherKept,
        RestoreNeedsAdmin,
        DevBuild,
        EnableNeedsAdmin,
        OwnerMismatch,
        Conflict,
        PrepareFailed { error: Box<TaskmgrError> },
        UiStartFailed { error: Box<TaskmgrError> },
        UiNotReady,
        UiExited { code: u32 },
        UiTimeout,
        UiNoResponse,
        WrongAccount,
        NotAllowed,
        HelperNotStarted,
        HelperBusy,
        HelperExited { code: u32 },
        InvalidCaller,
        InvalidInstance,
        NoLauncher,
        RecordMissing,
        NotActive,
        NoSystemDirectory,
        CallerExited,
        CallerAccount,
        CallerSession,
        NoStandardToken,
        NoShell,
        ProgramBusy { error: Box<TaskmgrError> },
        DetachFailed { error: Box<TaskmgrError> },
        ProbeTimeout,
        SelfTestFailed { error: Box<TaskmgrError> },
        ProbeNameTaken,
        ProbeFilesFailed { error: Box<TaskmgrError> },
        ProbeUnexpectedExit,
        ProbeFallbackFailed,
        ProbeStartFailed { error: Box<TaskmgrError> },
        ProbeLeftoverFailed { error: Box<TaskmgrError> },
        ProbeCleanupFailed { error: Box<TaskmgrError> },
        ProbeRecordInvalid,
        ProbeKept {
            error: Box<TaskmgrError>,
            cleanup: Box<TaskmgrError>,
        },
        ValueTooLong,
        Modified,
        RecordTooLong,
        RecordCorrupt,
        RecordMismatch,
        EntryChangeFailed { error: Box<TaskmgrError> },
        RegistryCallFailed { api: registry::Call, code: u32 },
        RefusedWithCause { error: Box<TaskmgrError>, cause: Cause },
        AlreadyReplaced,
        ChangedBeforeEnable,
        RestoreIncomplete {
            error: Box<TaskmgrError>,
            recovery: Box<TaskmgrError>,
        },
        ChangedAfterWrite,
        CommitFailed {
            error: Box<TaskmgrError>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            recovery: Option<Box<TaskmgrError>>,
        },
        ChangedBeforeRestore,
        VerifyFailed,
        Service { issue: ServiceIssue },
        Io {
            #[serde(default, skip_serializing_if = "Option::is_none")]
            code: Option<u32>,
            message: String,
        },
        Hresult { code: i32, message: String },
        Text { message: String },
    }

    impl TaskmgrError {
        pub fn diagnostic(&self) -> Cow<'static, str> {
            "task manager replacement unavailable on Linux".into()
        }
    }

    #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    pub struct Status {
        pub state: TaskmgrState,
        pub can_enable: bool,
        pub can_restore: bool,
        pub recovery_path: String,
        pub detail: TaskmgrDetail,
    }

    impl Status {
        pub fn summary(&self) -> String {
            self.state.to_string()
        }
    }

    #[derive(Debug)]
    pub struct Failure {
        pub step: Step,
        pub error: TaskmgrError,
    }

    impl Failure {
        pub fn log(&self) -> String {
            "task manager replacement unavailable on Linux".into()
        }
    }

    pub fn run_mode(_assets: Option<Assets>) -> Option<i32> {
        None
    }

    pub fn launcher_main() -> i32 {
        1
    }

    pub fn recover_main() -> i32 {
        1
    }

    pub fn status() -> Result<Status, TaskmgrError> {
        Ok(Status::default())
    }

    pub fn open_native() -> Result<(), TaskmgrError> {
        Err(TaskmgrError::NotAllowed)
    }

    pub fn manage(_action: ManageTaskmgrAction) -> Result<Status, Box<Failure>> {
        Err(Box::new(Failure {
            step: Step::Check,
            error: TaskmgrError::NotAllowed,
        }))
    }

    pub mod ready {
        pub struct Completion;

        impl Completion {
            pub fn should_show(&self) -> bool {
                false
            }

            pub fn acknowledge(self) {}
        }

        pub fn queue(_args: &[String]) -> bool {
            false
        }

        pub fn complete() -> Vec<Completion> {
            Vec::new()
        }
    }
}

pub mod folder {
    use std::path::{Path, PathBuf};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Place {
        Safe,
        User,
        Unsafe,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Contents {
        Empty,
        Argus,
        Other,
    }

    #[derive(Debug, Clone)]
    pub struct Assessment {
        pub place: Place,
        pub contents: Contents,
    }

    #[derive(Debug, Clone)]
    pub struct Failure;

    pub fn program_files() -> Option<PathBuf> {
        None
    }

    pub fn assess(_dir: &Path) -> Result<Assessment, Failure> {
        Err(Failure)
    }

    pub fn prepare(_dir: &Path, _note: &mut dyn FnMut(&str)) -> Result<(), Failure> {
        Err(Failure)
    }
}

pub mod inspector {
    pub fn query(request: argus_core::inspector::Request) -> argus_core::inspector::Report {
        #[cfg(target_os = "linux")]
        {
            argus_core::inspector::query(request)
        }
        #[cfg(not(target_os = "linux"))]
        {
            argus_core::inspector::Report {
                request,
                error: Some(argus_core::actions::ActionError::Failed),
                incomplete: true,
                ..Default::default()
            }
        }
    }
}
