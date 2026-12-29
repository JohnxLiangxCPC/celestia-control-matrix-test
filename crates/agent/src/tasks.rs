use gateway_contracts::TaskState::{self, *};

pub fn transition(from: &TaskState, to: &TaskState, authoritative: bool) -> bool {
    match from {
        Submitted => matches!(to, Working | Completed | Failed | CancelRequested | Unknown),
        Working => matches!(
            to,
            InputRequired | ApprovalRequired | Completed | Failed | CancelRequested | Unknown
        ),
        InputRequired | ApprovalRequired => matches!(to, Working | CancelRequested | Failed),
        CancelRequested => matches!(to, Canceled | Completed | Failed | Unknown),
        Unknown => authoritative && !matches!(to, Submitted | Unknown),
        Completed | Failed | Canceled => false,
    }
}

pub fn project(native: &str) -> Option<TaskState> {
    Some(match native {
        "TASK_STATE_SUBMITTED" => Submitted,
        "TASK_STATE_WORKING" => Working,
        "TASK_STATE_COMPLETED" => Completed,
        "TASK_STATE_CANCELED" => Canceled,
        "TASK_STATE_FAILED" | "TASK_STATE_REJECTED" => Failed,
        "TASK_STATE_INPUT_REQUIRED" | "TASK_STATE_AUTH_REQUIRED" => InputRequired,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terminal_states_and_authoritative_recovery() {
        for state in [Completed, Canceled, Failed] {
            assert!(!transition(&state, &Working, true));
        }
        assert!(transition(&CancelRequested, &Completed, false));
        assert!(!transition(&Unknown, &Working, false));
        assert!(transition(&Unknown, &Working, true));
        assert_eq!(project("TASK_STATE_REJECTED"), Some(Failed));
        assert_eq!(project("new"), None);
    }
}
