//! Exercise the ScreenGlow authorization bridge with real SGLP loopback clients.

use std::{net::SocketAddrV4, sync::Arc, time::Duration};

use screenglow_core::model::{GameApplication, GameSettings};
use screenglow_sglp::{GameServer, ServerState};
use sglp_client::{Client, ConnectionState, Options};
use sglp_core::{Capability, FieldFormat, FieldRequest, Hello, Token, VERSION, Welcome};
use tokio::time::{sleep, timeout};

fn producer(endpoint: SocketAddrV4, token: Token, id: &str) -> Client {
    Client::connect(Options {
        endpoint,
        reconnect: false,
        hello: Hello {
            protocol_version: VERSION,
            application_id: id.into(),
            application_name: "ScreenGlow integration fixture".into(),
            token,
            capabilities: vec![Capability::DirectionalLighting, Capability::Events],
            field: Some(FieldRequest {
                width: 16,
                height: 8,
                format: FieldFormat::Rgb8Srgb,
                target_fps: 30,
            }),
        },
    })
    .expect("start SGLP client")
}

async fn wait_for_listener(server: &GameServer, previous: Option<SocketAddrV4>) -> SocketAddrV4 {
    timeout(Duration::from_secs(5), async {
        loop {
            if let ServerState::Listening(endpoint) = server.state()
                && previous != Some(endpoint)
            {
                return endpoint;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("listener state")
}

async fn welcome(client: &Client) -> Arc<Welcome> {
    let mut states = client.state();
    let state = timeout(
        Duration::from_secs(5),
        states.wait_for(|state| matches!(state, ConnectionState::Connected { .. })),
    )
    .await
    .expect("connection deadline")
    .expect("state channel open");
    let ConnectionState::Connected { welcome, .. } = &*state else {
        unreachable!("waited for a connected client");
    };
    Arc::clone(welcome)
}

async fn disconnects(client: &Client) {
    let mut states = client.state();
    let _state = timeout(
        Duration::from_secs(5),
        states.wait_for(|state| *state == ConnectionState::Disconnected),
    )
    .await
    .expect("disconnection deadline")
    .expect("state channel open");
}

#[tokio::test]
async fn launch_permissions_and_rotation_apply_to_negotiated_sessions() {
    let root = std::env::temp_dir().join(format!("screenglow-loopback-policy-{}", std::process::id()));
    std::fs::create_dir(&root).expect("isolated credential root");
    let path = root.join("sglp-token");
    let listener =
        GameServer::start(path.clone(), Arc::new(|| {}), Arc::new(|| {})).expect("controller thread");
    assert_eq!(listener.state(), ServerState::Disabled);
    assert!(!path.exists());

    let mut settings = GameSettings {
        enabled: true,
        port: 0,
        ask_new_games: true,
        allow_lighting: false,
        ..GameSettings::default()
    };
    settings.applications.insert(
        "org.example.allowed".into(),
        GameApplication {
            name: "Allowed".into(),
            allowed: true,
        },
    );
    listener.configure(&settings);
    let endpoint = wait_for_listener(&listener, None).await;
    assert!(endpoint.ip().is_loopback());
    let token = listener.credential().expect("private credential");
    let unknown = producer(endpoint, token.clone(), "org.example.unknown");
    disconnects(&unknown).await;
    let events_only = producer(endpoint, token.clone(), "org.example.allowed");
    assert_eq!(welcome(&events_only).await.capabilities, [Capability::Events]);

    settings.allow_lighting = true;
    settings.allow_events = false;
    listener.configure(&settings);
    disconnects(&events_only).await;
    let new_endpoint = wait_for_listener(&listener, Some(endpoint)).await;
    let directional = producer(new_endpoint, token.clone(), "org.example.allowed");
    assert_eq!(
        welcome(&directional).await.capabilities,
        [Capability::DirectionalLighting]
    );
    listener.rotate_credential();
    disconnects(&directional).await;

    let old_token = token;
    let old_client = producer(new_endpoint, old_token, "org.example.allowed");
    disconnects(&old_client).await;
    let new_client = producer(
        new_endpoint,
        listener.credential().expect("rotated credential"),
        "org.example.allowed",
    );
    welcome(&new_client).await;
    settings.ask_new_games = false;
    listener.configure(&settings);
    let unapproved = producer(
        new_endpoint,
        listener.credential().expect("rotated credential"),
        "org.example.unapproved",
    );
    welcome(&unapproved).await;
    settings.ask_new_games = true;
    listener.configure(&settings);
    disconnects(&unapproved).await;
    listener.shutdown();
    disconnects(&new_client).await;
    std::fs::remove_dir_all(root).expect("remove test profile");
}

#[tokio::test]
async fn rotation_works_while_disabled_and_when_the_port_is_occupied() {
    let root = tempfile::tempdir().expect("test profile");
    let listener = GameServer::start(root.path().join("sglp-token"), Arc::new(|| {}), Arc::new(|| {}))
        .expect("controller thread");
    let original = listener.credential().expect("initial credential");
    let occupied = std::net::TcpListener::bind("127.0.0.1:0").expect("occupy port");
    for attempt in 0..2 {
        if attempt == 1 {
            listener.configure(&GameSettings {
                enabled: true,
                port: occupied.local_addr().expect("address").port(),
                ..GameSettings::default()
            });
            timeout(Duration::from_secs(5), async {
                while !matches!(listener.state(), ServerState::Failed(_)) {
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("bind failure");
        }
        let previous = listener.credential().expect("previous credential");
        listener.rotate_credential();
        timeout(Duration::from_secs(5), async {
            loop {
                if let Some(result) = listener.rotation_result() {
                    result.expect("rotation succeeded");
                    break;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("rotation completed");
        let current = listener.credential().expect("current credential");
        assert_ne!(current.expose_secret(), previous.expose_secret());
        assert_ne!(current.expose_secret(), original.expose_secret());
    }
}
