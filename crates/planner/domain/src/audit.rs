//! The audit log: who changed what (`audit_event`, SERVER-SPEC §5.14).
//!
//! An entry names the actor, the action, the entity and a summary of the
//! change made of ids, flags and integers only. The types admit nothing else,
//! so no title, description or other user text can reach the log.

use crate::{Id, Instant, Version};

/// Who made a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AuditActor {
    User,
    System,
    Agent,
}

impl AuditActor {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            AuditActor::User => "user",
            AuditActor::System => "system",
            AuditActor::Agent => "agent",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "user" => Some(AuditActor::User),
            "system" => Some(AuditActor::System),
            "agent" => Some(AuditActor::Agent),
            _ => None,
        }
    }
}

/// One value of a change summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuditValue {
    Id(Id),
    Flag(bool),
    Integer(i64),
}

/// One entry of the audit log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEvent {
    pub id: Id,
    pub actor: AuditActor,
    /// `<entity>.<what happened>`, as `schedule_block.locked`.
    pub action: String,
    /// The table of the changed row.
    pub entity: String,
    pub entity_id: Option<Id>,
    /// The change in camelCase names (`planId`, `locked`, `version`).
    pub summary: Vec<(String, AuditValue)>,
    pub version: Version,
    pub created_at: Instant,
    pub updated_at: Instant,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actor_names_round_trip() {
        for actor in [AuditActor::User, AuditActor::System, AuditActor::Agent] {
            assert_eq!(AuditActor::parse(actor.as_str()), Some(actor));
        }
        assert_eq!(AuditActor::parse("User"), None);
        assert_eq!(AuditActor::parse("owner"), None);
    }
}
