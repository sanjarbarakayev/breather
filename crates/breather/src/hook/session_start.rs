//! SessionStart: the machine's state and the rules for heavy work, once per session.

use breather_proto::{Request, Response};
use serde_json::{Map, Value};

use super::{Env, Event, now_ms, output, text};

pub(super) fn session_start(env: &Env) -> Option<Value> {
    let context = match env.ask(&Request::Status) {
        None => text::DOWN_START.to_owned(),
        Some(Response::Status {
            sample,
            jobs,
            queue,
            ..
        }) => text::session_start(sample.as_ref(), &jobs, &queue, now_ms()),
        Some(_) => return None,
    };
    output(Event::SessionStart, Map::new(), &[context])
}
