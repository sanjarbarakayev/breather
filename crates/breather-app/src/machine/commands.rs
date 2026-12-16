//! The Machine module's palette commands: the same actions the job page buttons run.

use super::model::RowId;
use super::module::{JobAction, Machine, key};
use crate::module::Command;
use crate::strings;
use breather_proto::JobRef;

/// One command per button a job page offers, plus the freeze switch. A command whose button
/// asks first carries the row whose page shows the question.
pub fn commands(machine: &Machine) -> Vec<Command> {
    let state = machine.state();
    let mut out = Vec::new();
    for row in state.model().rows() {
        let Some(info) = state.job_info(&row.id) else {
            continue;
        };
        let page = key(&row.id);
        // Two jobs of one kind must not look alike: the palette can stop either.
        let (tag, plain) = match &row.id {
            RowId::Queue(id) => (format!("#{id}"), id.to_string()),
            RowId::Pid(pid) => (format!("pid {pid}"), format!("pid {pid}")),
            _ => continue,
        };
        for action in info.actions {
            let m = machine.clone();
            match action {
                JobAction::Stop { target, .. } => {
                    let id = row.id.clone();
                    out.push(Command {
                        label: format!("{} {} {tag}", strings::STOP(), info.kind),
                        alias: format!("{} {} {plain}", strings::ALIAS_STOP(), info.kind),
                        // The page is always shown: the job may need the question by run time.
                        row: Some(page.clone()),
                        run: Box::new(move |cx| {
                            let confirm = stop_needs_confirm(&m, &id, &target);
                            m.stop(target, confirm, cx);
                        }),
                    });
                }
                JobAction::Allow(id) => out.push(Command {
                    label: format!("{} {} {tag}", strings::ALLOW(), info.kind),
                    alias: format!("{} {} {plain}", strings::ALIAS_ALLOW(), info.kind),
                    row: None,
                    run: Box::new(move |cx| m.allow(id, cx)),
                }),
                JobAction::Resume(_) => {}
            }
        }
    }
    let m = machine.clone();
    match state.snapshot().freeze_enabled {
        Some(true) => out.push(Command {
            label: strings::FREEZE_CMD_OFF().to_string(),
            alias: strings::ALIAS_FREEZE().to_string(),
            row: None,
            run: Box::new(move |cx| m.set_freeze(false, cx)),
        }),
        Some(false) => out.push(Command {
            label: strings::FREEZE_CMD_ON().to_string(),
            alias: strings::ALIAS_FREEZE().to_string(),
            row: Some(key(&RowId::Overview)),
            run: Box::new(move |cx| m.set_freeze(true, cx)),
        }),
        None => {}
    }
    out
}

/// Read when the command runs, not when the palette opened: a waiting job may have started.
/// A job that is gone acts at once and the reply says so.
fn stop_needs_confirm(machine: &Machine, id: &RowId, target: &JobRef) -> bool {
    machine.state().job_info(id).is_some_and(|info| {
        info.actions
            .iter()
            .any(|a| matches!(a, JobAction::Stop { target: t, confirm: true } if t == target))
    })
}
