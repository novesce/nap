//! Qt owns the view. A single Rust worker serializes changes and keeps slow
//! service calls and GPU probes off the UI thread.
mod backend;
mod gpu;

use qmetaobject::*;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

qrc!(resources,
    "qml" as "nap" {
        "Main.qml",
        "qmldir",
        "Desk.qml",
        "Bevel.qml",
        "ActionButton.qml",
        "Picker.qml",
        "Curve.qml",
        "Glyph.qml",
    }
);

#[derive(QObject, Default)]
struct Bridge {
    base: qt_base_class!(trait QObject),
    requests: Option<Sender<String>>,
    replies: Option<Receiver<String>>,
    request: qt_method!(
        fn request(&self, data: QString) {
            if let Some(tx) = &self.requests {
                let _ = tx.send(data.to_string());
            }
        }
    ),
    poll: qt_method!(
        fn poll(&self) -> QString {
            match self.replies.as_ref().map(Receiver::try_recv) {
                Some(Ok(reply)) => reply.into(),
                Some(Err(TryRecvError::Empty)) => QString::default(),
                _ => r#"{"error":"The control worker stopped. Reopen NAP."}"#.into(),
            }
        }
    ),
}

fn main() {
    let (tx, rx) = mpsc::channel::<String>();
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let mut app = backend::Controller::default();
        for data in rx {
            let result = app
                .run(&data)
                .unwrap_or_else(|e| serde_json::json!({"error":format!("{e:#}")}));
            if send.send(result.to_string()).is_err() {
                break;
            }
        }
    });
    resources();
    let bridge = QObjectBox::new(Bridge {
        requests: Some(tx),
        replies: Some(receive),
        ..Default::default()
    });
    let mut engine = QmlEngine::new();
    engine.set_object_property("controller".into(), bridge.pinned());
    engine.load_url(QUrl::from(QString::from("qrc:/nap/Main.qml")));
    engine.exec();
}
