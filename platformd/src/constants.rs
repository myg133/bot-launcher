use agent_sidecar_contracts::{
    HEARTBEAT_EVENT_KIND, SETTLED_EVENT_KIND, STEP_COMPLETED_EVENT_KIND, TOOL_CALL_EVENT_KIND,
    TURN_EVENT_KIND,
};

pub(crate) const KIND_TURN: &str = TURN_EVENT_KIND;
pub(crate) const KIND_STEP_COMPLETED: &str = STEP_COMPLETED_EVENT_KIND;
pub(crate) const KIND_TOOL_CALL: &str = TOOL_CALL_EVENT_KIND;
pub(crate) const KIND_HEARTBEAT: &str = HEARTBEAT_EVENT_KIND;
pub(crate) const KIND_SETTLED: &str = SETTLED_EVENT_KIND;

pub(crate) const MAX_AUTO_RECOVERIES: i64 = 3;
pub(crate) const HARD_SIDE_CAP_SECONDS: u32 = 86_400;
