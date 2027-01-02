//! Bounded best-effort CSP delivery, isolated from page credentials and cache.
use crate::{Client, Credentials, PageRequest, ReferrerPolicy, ResourcePolicy, Url};
use donnatella_policy::Violation;
use serde_json::json;
use std::sync::{mpsc, Arc, OnceLock};
use std::time::Duration;

enum Task {
    Send(Violation),
    Drain(mpsc::Sender<()>),
}
static TASKS: OnceLock<mpsc::SyncSender<Task>> = OnceLock::new();

/// Process-wide, like the profile. The store is used only for HSTS.
pub fn enable_reporting(store: fn() -> Arc<donnatella_storage::Store>) {
    TASKS.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel(64);
        std::thread::spawn(move || {
            for task in rx {
                match task {
                    Task::Drain(done) => {
                        let _ = done.send(());
                    }
                    Task::Send(event) => deliver(event, store()),
                }
            }
        });
        tx
    });
    donnatella_policy::set_report_sender(|event| {
        if let Some(tasks) = TASKS.get() {
            let _ = tasks.try_send(Task::Send(event));
        }
    });
}

/// Give command-line runs a bounded opportunity to deliver pending reports.
pub struct Drain;
impl Drop for Drain {
    fn drop(&mut self) {
        let (tx, rx) = mpsc::channel();
        if TASKS
            .get()
            .is_some_and(|tasks| tasks.try_send(Task::Drain(tx)).is_ok())
        {
            let _ = rx.recv_timeout(Duration::from_secs(2));
        }
    }
}

fn deliver(v: Violation, store: Arc<donnatella_storage::Store>) {
    let Ok(page) = Url::parse(&v.document) else {
        return;
    };
    let client = Client {
        transport_store: Some(store),
        policy: ResourcePolicy::default().for_document(&v.document),
        referrer_policy: ReferrerPolicy::NoReferrer,
        timeout: Some(Duration::from_secs(3)),
        max_redirects: 0,
        ..Default::default()
    };
    let payload = if v.modern {
        json!([{"type":"csp-violation","age":0,"url":v.document,"body":{
            "documentURL":v.document,"blockedURL":v.blocked,"effectiveDirective":v.directive,
            "originalPolicy":v.original,"disposition":v.disposition,"statusCode":0
        }}])
    } else {
        json!({"csp-report":{
            "document-uri":v.document,"blocked-uri":v.blocked,"effective-directive":v.directive,
            "violated-directive":v.directive,"original-policy":v.original,
            "disposition":v.disposition,"status-code":0
        }})
    }
    .to_string();
    for endpoint in v.endpoints {
        if v.modern {
            let Ok(url) = Url::parse(&endpoint) else {
                continue;
            };
            let _ = crate::request_for_script(
                &client,
                &PageRequest {
                    method: "POST",
                    url: &url,
                    page: &page,
                    body: payload.as_bytes(),
                    headers: &[("Content-Type".into(), "application/reports+json".into())],
                    opaque_origin: false,
                    same_origin_only: false,
                    credentials: Credentials::Omit,
                },
            );
        } else {
            let _ = crate::post_with(
                &client,
                &endpoint,
                "application/csp-report",
                payload.as_bytes(),
            );
        }
    }
}
