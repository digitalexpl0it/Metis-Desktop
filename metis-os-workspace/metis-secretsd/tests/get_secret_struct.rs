//! `GetSecret` must return one Secret Service struct, not four flattened fields.
//! GitHub CLI / godbus reject the flattened reply with "length mismatch".

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

use metis_secretsd::dbus_api::{
    AppState, COLLECTION_PATH, CollectionIface, SERVICE_PATH, ServiceIface, WireSecret,
};
use metis_secretsd::vault::Vault;
use zbus::{OwnedObjectPath, OwnedVariant, Variant};

struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start_session_bus() -> Option<(KillOnDrop, String)> {
    let mut child = Command::new("dbus-daemon")
        .args(["--session", "--print-address=1", "--nofork"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let mut addr = String::new();
    BufReader::new(stdout).read_line(&mut addr).ok()?;
    let addr = addr.trim().to_string();
    if addr.is_empty() {
        let _ = child.kill();
        return None;
    }
    Some((KillOnDrop(child), addr))
}

#[tokio::test]
async fn get_secret_returns_one_oayays_struct() {
    let Some((_bus, addr)) = start_session_bus() else {
        eprintln!("skip: dbus-daemon is not available");
        return;
    };

    let dir = std::env::temp_dir().join(format!(
        "metis-secretsd-getsecret-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");

    let mut vault = Vault::open_in(dir.clone()).expect("open vault dir");
    vault.unlock_with_dek([7u8; 32]).expect("unlock vault");

    let server = zbus::connection::Builder::address(addr.as_str())
        .build()
        .await
        .expect("server bus");
    server
        .request_name("org.freedesktop.secrets")
        .await
        .expect("claim secrets name");

    let state = AppState::new(vault, server.clone());
    server
        .object_server()
        .at(
            SERVICE_PATH,
            ServiceIface {
                state: state.clone(),
            },
        )
        .await
        .expect("serve Service");
    server
        .object_server()
        .at(
            COLLECTION_PATH,
            CollectionIface {
                state: state.clone(),
            },
        )
        .await
        .expect("serve Collection");

    let client = zbus::connection::Builder::address(addr.as_str())
        .build()
        .await
        .expect("client bus");

    let service = zbus::Proxy::new(
        &client,
        "org.freedesktop.secrets",
        SERVICE_PATH,
        "org.freedesktop.Secret.Service",
    )
    .await
    .expect("service proxy");
    let (_out, session): (OwnedVariant, OwnedObjectPath) = service
        .call("OpenSession", &("plain", Variant::from("")))
        .await
        .expect("open session");

    let collection = zbus::Proxy::new(
        &client,
        "org.freedesktop.secrets",
        COLLECTION_PATH,
        "org.freedesktop.Secret.Collection",
    )
    .await
    .expect("collection proxy");

    let dummy = b"dummy-gh-token-not-real";
    let secret = WireSecret {
        session: session.clone(),
        parameters: Vec::new(),
        value: dummy.to_vec(),
        content_type: "text/plain; charset=utf-8".into(),
    };
    let mut attrs = HashMap::new();
    attrs.insert("username".to_string(), "alice".to_string());
    attrs.insert("service".to_string(), "gh:github.com".to_string());
    let mut props: HashMap<String, Variant<'_>> = HashMap::new();
    props.insert(
        "org.freedesktop.Secret.Item.Label".into(),
        Variant::from("Password for 'alice' on 'gh:github.com'"),
    );
    props.insert(
        "org.freedesktop.Secret.Item.Attributes".into(),
        Variant::from(attrs),
    );
    let (item, _prompt): (OwnedObjectPath, OwnedObjectPath) = collection
        .call("CreateItem", &(props, secret, true))
        .await
        .expect("create item");

    let reply = client
        .call_method(
            Some("org.freedesktop.secrets"),
            item.as_str(),
            Some("org.freedesktop.Secret.Item"),
            "GetSecret",
            &(&session,),
        )
        .await
        .expect("GetSecret");
    let signature = reply.header().signature().to_string();
    assert_ne!(
        signature, "oayays",
        "GetSecret must not flatten the secret into four body values"
    );
    let got: WireSecret = reply
        .body()
        .deserialize()
        .expect("zbus clients, including GNOME import, read one secret struct");
    assert_eq!(got.value, dummy);

    let _ = std::fs::remove_dir_all(&dir);
}
