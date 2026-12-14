//! Contacts saved on one device of an account reach its other devices (through the encrypted
//! vault): a contact added with a name, a rename, and a contact added on the second device.
//!
//! `CHATAPP_E2E_SERVER=http://127.0.0.1:8081 cargo test -p chat-core --test e2e_contact_sync`

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chat_core::{Core, CoreConfig, EventSink};
use serde_json::Value;

/// Keeps what the core tells the interface, as the apps receive it.
#[derive(Default)]
struct Recorded(std::sync::Mutex<Vec<(String, Value)>>);

impl EventSink for Recorded {
    fn emit(&self, event: &str, payload: Value) {
        self.0.lock().unwrap().push((event.to_string(), payload));
    }
}

fn server() -> String {
    std::env::var("CHATAPP_E2E_SERVER").unwrap_or_default()
}

fn device(dir: &Path) -> Core {
    device_with(dir, Arc::new(Recorded::default()))
}

fn device_with(dir: &Path, events: Arc<Recorded>) -> Core {
    std::fs::create_dir_all(dir).unwrap();
    Core::start(CoreConfig {
        data_dir: dir.to_path_buf(),
        db_key: [7u8; 32],
        default_server_url: server(),
        platform: "cli".into(),
        events,
    })
    .unwrap()
}

const PASSWORD: &str = "Contact-sync-test-1";

/// The name `core` has saved for the contact with this number, once it has the contact.
async fn saved_name(core: &Core, number: &str) -> Option<Option<String>> {
    let contacts = core.run(|i| async move { i.list_contacts() }).await.unwrap();
    contacts.into_iter().find(|c| c.number == number).map(|c| c.local_name)
}

async fn wait_name(core: &Core, who: &str, number: &str, name: &str) {
    let start = Instant::now();
    loop {
        let got = saved_name(core, number).await;
        if got == Some(Some(name.to_string())) {
            eprintln!("{who}: has {name:?} after {:.1}s", start.elapsed().as_secs_f32());
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(60), "{who}: no contact named {name:?} after 60 s (has {got:?})");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn saved_contacts_reach_the_other_device() {
    if server().is_empty() {
        eprintln!("CHATAPP_E2E_SERVER not set, skipping");
        return;
    }
    let _ = env_logger::builder().try_init();
    let base = tempfile::tempdir().unwrap();
    let url = server();

    let register = |name: &'static str| {
        let (core, u) = (device(&base.path().join(name)), url.clone());
        async move {
            let r = core.run(move |i| async move { i.register_with_passphrase(&u, PASSWORD, name, "").await }).await.unwrap();
            (core, r.account.number)
        }
    };
    let (phone, my_number) = register("phone").await;
    let (_bob, bob) = register("bob").await;
    let (_carol, carol) = register("carol").await;

    // The same account on a second device (password login), some time before anything is saved.
    let seen = Arc::new(Recorded::default());
    let desktop = device_with(&base.path().join("desktop"), seen.clone());
    let u = url.clone();
    desktop.run(move |i| async move { i.login(&u, &my_number, PASSWORD, "desktop", None).await }).await.unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;

    // Saved on the phone: appears on the desktop.
    let n = bob.clone();
    phone.run(move |i| async move { i.add_contact_by_number(&n, Some("Bob".into())).await }).await.unwrap();
    wait_name(&desktop, "desktop", &bob, "Bob").await;

    // A chat with Bob exists on both devices. Renaming him on the phone changes the chat's
    // title on the desktop too, and the desktop's interface is told so (it would otherwise
    // show the old name until the app is restarted).
    let id = phone.run(|i| async move { i.list_contacts() }).await.unwrap().into_iter().find(|c| c.number == bob).unwrap().account_id;
    let conv = phone.run(move |i| async move { i.open_direct_conversation(&id).await }).await.unwrap();
    let start = Instant::now();
    while !desktop.run(|i| async move { i.list_conversations() }).await.unwrap().iter().any(|c| c.title == "Bob") {
        assert!(start.elapsed() < Duration::from_secs(60), "desktop: the chat with Bob did not arrive ({})", conv.id);
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    seen.0.lock().unwrap().clear();
    let id = phone.run(|i| async move { i.list_contacts() }).await.unwrap().into_iter().find(|c| c.number == bob).unwrap().account_id;
    phone.run(move |i| async move { i.rename_contact(&id, Some("Bobby".into())) }).await.unwrap();
    wait_name(&desktop, "desktop", &bob, "Bobby").await;
    let start = Instant::now();
    while !seen.0.lock().unwrap().iter().any(|(e, p)| e == "conversation_updated" && p["title"] == "Bobby") {
        assert!(start.elapsed() < Duration::from_secs(5), "desktop: the interface was not told the chat is now titled Bobby");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Renamed on the desktop: the phone follows.
    let id = desktop.run(|i| async move { i.list_contacts() }).await.unwrap().into_iter().find(|c| c.number == bob).unwrap().account_id;
    desktop.run(move |i| async move { i.rename_contact(&id, Some("Robert".into())) }).await.unwrap();
    wait_name(&phone, "phone", &bob, "Robert").await;

    // Saved on the desktop: appears on the phone.
    let n = carol.clone();
    desktop.run(move |i| async move { i.add_contact_by_number(&n, Some("Carol".into())).await }).await.unwrap();
    wait_name(&phone, "phone", &carol, "Carol").await;

    // A third device linked by QR code: it gets the contacts saved before it existed...
    let (_dan, dan) = register("dan").await;
    let tablet = device(&base.path().join("tablet"));
    let u = url.clone();
    let link = tablet.run(move |i| async move { i.link_create(&u, "tablet").await }).await.unwrap();
    let waiting = {
        let core = tablet.clone();
        tokio::spawn(async move { core.run(|i| async move { i.link_wait().await }).await })
    };
    phone.run(move |i| async move { i.link_approve(Some(&link)).await }).await.unwrap();
    waiting.await.unwrap().unwrap();
    wait_name(&tablet, "tablet", &bob, "Robert").await;
    wait_name(&tablet, "tablet", &carol, "Carol").await;
    // ...and the ones saved after, in both directions.
    let n = dan.clone();
    phone.run(move |i| async move { i.add_contact_by_number(&n, Some("Dan".into())).await }).await.unwrap();
    wait_name(&tablet, "tablet", &dan, "Dan").await;
    wait_name(&desktop, "desktop", &dan, "Dan").await;
    let id = tablet.run(|i| async move { i.list_contacts() }).await.unwrap().into_iter().find(|c| c.number == dan).unwrap().account_id;
    tablet.run(move |i| async move { i.rename_contact(&id, Some("Daniel".into())) }).await.unwrap();
    wait_name(&phone, "phone", &dan, "Daniel").await;
    wait_name(&desktop, "desktop", &dan, "Daniel").await;
}
