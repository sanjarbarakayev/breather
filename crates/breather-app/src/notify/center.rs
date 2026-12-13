//! Delivery through `UNUserNotificationCenter`. Thin objc2 glue: the rules live in `rules`.
//! The center only works for a process that runs from an app bundle; elsewhere it is a no-op.

use std::cell::Cell;
use std::time::{SystemTime, UNIX_EPOCH};

use block2::{DynBlock, RcBlock};
use futures::channel::mpsc::UnboundedSender;
use objc2::rc::Retained;
use objc2::runtime::{Bool, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_foundation::{NSBundle, NSError, NSObject, NSObjectProtocol, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
    UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};

use super::Note;

/// The delegate runs on whatever queue the system picks, so it holds only a `Send` channel:
/// the main thread drains it and does all the AppKit and GPUI work.
pub struct Ivars {
    clicks: UnboundedSender<String>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and the class has no Drop.
    #[unsafe(super(NSObject))]
    #[name = "BreatherNotificationDelegate"]
    #[ivars = Ivars]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        // A menubar app is always "foreground": still show the banner, and keep the note in
        // Notification Center after the banner goes.
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            completion: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            let shown =
                UNNotificationPresentationOptions::Banner | UNNotificationPresentationOptions::List;
            completion.call((shown,));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            completion: &DynBlock<dyn Fn()>,
        ) {
            let id = response.notification().request().identifier().to_string();
            if let Some(key) = row_key_of(&id) {
                let _ = self.ivars().clicks.unbounded_send(key.to_string());
            }
            completion.call(());
        }
    }
);

impl Delegate {
    fn new(clicks: UnboundedSender<String>) -> Retained<Delegate> {
        let this = Delegate::alloc().set_ivars(Ivars { clicks });
        // SAFETY: NSObject's init takes no arguments.
        unsafe { msg_send![super(this), init] }
    }
}

/// Request identifiers are `<n>:<row key>`; `n` keeps two notes for one row apart.
fn identifier(n: u64, row_key: &str) -> String {
    format!("{n}:{row_key}")
}

fn row_key_of(identifier: &str) -> Option<&str> {
    identifier.split_once(':').map(|(_, key)| key)
}

/// The log line for a delivery that failed; nothing when it went through.
fn delivery_failure(title: &str, error: Option<&str>) -> Option<String> {
    error.map(|e| format!("breather-app: notification {title:?} not delivered: {e}"))
}

/// Request numbers start from the launch time, so a new launch never reuses the identifier
/// of a note still listed in Notification Center (which would replace it).
fn first_request_number() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

enum Live {
    Bundle {
        center: Retained<UNUserNotificationCenter>,
        // The center holds its delegate weakly.
        _delegate: Retained<Delegate>,
    },
    NoBundle,
}

pub struct Center {
    live: Live,
    counter: Cell<u64>,
}

impl Center {
    /// Outside a bundle (tests, `cargo run`) the center has no identity: log and do nothing.
    /// Inside one, asks for permission once; macOS remembers the answer.
    pub fn start(clicks: UnboundedSender<String>) -> Center {
        if NSBundle::mainBundle().bundleIdentifier().is_none() {
            eprintln!("breather-app: not running from a bundle, notifications are off");
            return Center {
                live: Live::NoBundle,
                counter: Cell::new(first_request_number()),
            };
        }
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let delegate = Delegate::new(clicks);
        center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        let done = RcBlock::new(|granted: Bool, error: *mut NSError| {
            // SAFETY: the system passes a valid NSError or null.
            if let Some(e) = unsafe { error.as_ref() } {
                eprintln!("breather-app: notification permission failed: {e}");
            } else if !granted.as_bool() {
                eprintln!("breather-app: notification permission denied");
            }
        });
        center.requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert,
            &done,
        );
        Center {
            live: Live::Bundle {
                center,
                _delegate: delegate,
            },
            counter: Cell::new(first_request_number()),
        }
    }

    pub fn deliver(&self, note: &Note) {
        let Live::Bundle { center, .. } = &self.live else {
            eprintln!(
                "breather-app: notification skipped (no bundle): {}",
                note.title
            );
            return;
        };
        let n = self.counter.get() + 1;
        self.counter.set(n);
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&note.title));
        content.setBody(&NSString::from_str(&note.body));
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(&identifier(n, &note.row_key)),
            &content,
            None,
        );
        let title = note.title.clone();
        let done = RcBlock::new(move |error: *mut NSError| {
            // SAFETY: the system passes a valid NSError or null.
            let error = unsafe { error.as_ref() }.map(|e| e.to_string());
            if let Some(line) = delivery_failure(&title, error.as_deref()) {
                eprintln!("{line}");
            }
        });
        center.addNotificationRequest_withCompletionHandler(&request, Some(&done));
    }
}

#[cfg(test)]
mod tests {
    use super::{delivery_failure, first_request_number, identifier, row_key_of};

    #[test]
    fn identifier_round_trips_row_key() {
        assert_eq!(row_key_of(&identifier(3, "q:7")), Some("q:7"));
        assert_eq!(row_key_of(&identifier(1, "overview")), Some("overview"));
        assert_eq!(row_key_of("garbage"), None);
    }

    #[test]
    fn a_failed_delivery_is_logged_with_its_title() {
        assert_eq!(
            delivery_failure("Mac qizil zonada", Some("not allowed")).as_deref(),
            Some("breather-app: notification \"Mac qizil zonada\" not delivered: not allowed")
        );
        assert_eq!(delivery_failure("Mac qizil zonada", None), None);
    }

    #[test]
    fn request_numbers_do_not_restart_at_zero() {
        assert!(first_request_number() > 1_700_000_000_000);
    }
}
