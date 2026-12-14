use super::{connect, Endpoint};
use gachi_proto::signal::*;

/// One nearby lookup and one refused join against the deployed server, to watch in
/// `wrangler tail` how they end (both should be "ok"):
/// cargo test -p gachi live_endings -- --ignored --nocapture
#[test]
#[ignore = "talks to the deployed server"]
fn live_endings() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    tauri::async_runtime::block_on(async move {
        let e = Endpoint::parse(crate::settings::DEFAULT_SERVER);
        let zeros = "0".repeat(32);
        for url in [
            e.nearby_url(Some("192.168.0"), Some(&zeros)),
            e.join_url("ZZZZZZ"),
        ] {
            let (tx, mut rx) = connect(&url).await.expect("connects");
            let answer = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv()).await;
            println!(
                "{:?}",
                answer.map(|m| m.map(|m| format!("{m:?}").chars().take(40).collect::<String>()))
            );
            drop((tx, rx));
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        }
    });
}

/// How long opening a room takes against the deployed server (prints per step):
/// cargo test -p gachi open_timing -- --ignored --nocapture
#[test]
#[ignore = "talks to the deployed server"]
fn open_timing() {
    tauri::async_runtime::block_on(async move {
        let e = Endpoint::parse(crate::settings::DEFAULT_SERVER);
        for round in 1..=3 {
            let t = std::time::Instant::now();
            let (host, mut rx) = connect(&e.host_url(None)).await.expect("connects");
            let ws = t.elapsed();
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let t2 = std::time::Instant::now();
            let join_key = gachi_proto::to_hex(&[7; 32]);
            host.send(ToWorker::HostOpen {
                code: None,
                host_key: None,
                max_peers: 2,
                members: 1,
                join_key,
                join_kem: None,
                locked: false,
            })
            .unwrap();
            let Some(FromWorker::Opened { .. }) = rx.recv().await else {
                panic!("opened")
            };
            println!(
                "round {round}: websocket {:>4} ms · code on an open connection {:>4} ms",
                ws.as_millis(),
                t2.elapsed().as_millis()
            );
            host.send(ToWorker::Close).unwrap();
        }
    });
}

/// Against a running Worker (`cd worker && npx wrangler dev --port 8787`):
/// GACHI_TEST_WORKER=127.0.0.1:8787 cargo test -p gachi worker_roundtrip -- --ignored
#[test]
#[ignore = "needs a local Worker"]
fn worker_roundtrip() {
    let server = std::env::var("GACHI_TEST_WORKER").unwrap_or_else(|_| "127.0.0.1:8787".into());
    tauri::async_runtime::block_on(async move {
        let e = Endpoint::parse(&server);
        use gachi_net::joinseal;
        let host_join = joinseal::JoinKey::generate();
        let (host, mut host_rx) = connect(&e.host_url(None)).await.expect("host connects");
        let join_key = gachi_proto::to_hex(&host_join.public);
        host.send(ToWorker::HostOpen {
            code: None,
            host_key: None,
            max_peers: 4,
            members: 1,
            join_key,
            join_kem: Some(gachi_proto::to_hex(host_join.kem_public())),
            locked: true,
        })
        .unwrap();
        let Some(FromWorker::Opened { code, host_key }) = host_rx.recv().await else {
            panic!("opened")
        };
        assert_eq!(code.len(), 6);
        assert_eq!(host_key.len(), 32);

        // the newcomer gets the host's key, seals its request with the password in the key
        let (joiner, mut joiner_rx) = connect(&e.join_url(&code)).await.expect("joiner connects");
        let Some(FromWorker::Host {
            join_key,
            join_kem,
            locked: true,
        }) = joiner_rx.recv().await
        else {
            panic!("host key")
        };
        let host_pub = gachi_proto::key_from_hex(&join_key).unwrap();
        let join = JoinRequest {
            seats: 0,
            nat: None,
            profile: Profile {
                name: "B".into(),
                instrument: "건반".into(),
                color: None,
            },
            candidates: vec!["192.168.0.7:5555".parse().unwrap()],
            token: 42,
            key: [9; 32],
            aes: true,
            back: None,
        };
        let pw = joinseal::password_key(&code, "pw");
        // (a server that knows of the host's ML-KEM key hands it on: sealed to it too)
        let host_kem = join_kem.and_then(|k| gachi_proto::from_hex(&k));
        let (eph, sealed, answer_key) = joinseal::seal_to(
            &host_pub,
            host_kem.as_deref(),
            Some(&pw),
            &serde_json::to_vec(&join).unwrap(),
        )
        .unwrap();
        let sj = SealedJoin {
            eph: gachi_proto::to_hex(&eph),
            pw: true,
            sealed: gachi_proto::to_hex(&sealed),
        };
        joiner.send(ToWorker::Join { join: sj.clone() }).unwrap();
        let Some(FromWorker::JoinRequest { req, join: got }) = host_rx.recv().await else {
            panic!("join request")
        };
        assert_eq!(got, sj, "the sealed request reaches the host unchanged");
        let eph = gachi_proto::key_from_hex(&got.eph).unwrap();
        let (plain, reply) = host_join
            .open(
                &eph,
                Some(&pw),
                &gachi_proto::from_hex(&got.sealed).unwrap(),
            )
            .expect("host opens it");
        assert_eq!(serde_json::from_slice::<JoinRequest>(&plain).unwrap(), join);

        let welcome = Welcome {
            you: 2,
            room: RoomInfo {
                code: code.clone(),
                name: "r".into(),
                max_peers: 4,
                has_password: true,
            },
            kem: true,
            peers: vec![PeerInfo {
                seats: 0,
                nat: None,
                id: 1,
                profile: Profile {
                    name: "A".into(),
                    instrument: "기타".into(),
                    color: None,
                },
                is_host: true,
                candidates: vec!["192.168.0.6:4444".parse().unwrap()],
                token: 7,
                key: Some([3; 32]),
                aes: true,
                audio: None,
            }],
        };
        let sealed = SealedWelcome {
            sealed: gachi_proto::to_hex(&reply.seal(&serde_json::to_vec(&welcome).unwrap())),
        };
        host.send(ToWorker::Admit {
            req,
            admission: Admission::Accept { welcome: sealed },
        })
        .unwrap();
        let Some(FromWorker::Welcome { welcome: got }) = joiner_rx.recv().await else {
            panic!("welcome")
        };
        let opened = answer_key
            .open(&gachi_proto::from_hex(&got.sealed).unwrap())
            .expect("only the host could seal this");
        assert_eq!(serde_json::from_slice::<Welcome>(&opened).unwrap(), welcome);
        host.send(ToWorker::Close).unwrap();
    });
}

#[test]
fn picks_tls_unless_local() {
    let e = Endpoint::parse("gachi.me.workers.dev");
    assert!(e.secure);
    assert_eq!(e.host_url(None), "wss://gachi.me.workers.dev/ws/host");
    assert_eq!(
        e.join_url("K7MQ2X"),
        "wss://gachi.me.workers.dev/ws/join/K7MQ2X"
    );
    assert_eq!(
        e.host_url(Some("K7MQ2X")),
        "wss://gachi.me.workers.dev/ws/host?code=K7MQ2X"
    );
    assert!(!Endpoint::parse("127.0.0.1:8787").secure);
    assert!(!Endpoint::parse("localhost:8787").secure);
    assert!(!Endpoint::parse("[::1]:8787").secure);
    assert!(
        Endpoint::parse("192.168.0.10:8787").secure,
        "LAN servers need a scheme to go plain"
    );
    let e = Endpoint::parse("ws://192.168.0.10:8787");
    assert!(!e.secure && e.insecure_remote());
    let e = Endpoint::parse("https://gachi.me.workers.dev/");
    assert_eq!(
        (e.host_port.as_str(), e.secure),
        ("gachi.me.workers.dev", true)
    );
}

/// Which TLS the connection server and GitHub (the update check) agree to with us: the
/// connection server should take the post-quantum key exchange.
/// cargo test -p gachi live_tls -- --ignored --nocapture
#[test]
#[ignore = "talks to the deployed server and GitHub"]
fn live_tls() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    tauri::async_runtime::block_on(async move {
        let t = std::time::Instant::now();
        let cfg = super::tls_config().expect("certificates");
        println!("settings made in {:?}", t.elapsed());
        let server = Endpoint::parse(crate::settings::DEFAULT_SERVER).host_port;
        // (the server twice: the second is what a connection after the first costs)
        for host in [server.as_str(), &server, "api.github.com", "github.com"] {
            let tcp = tokio::net::TcpStream::connect((host, 443))
                .await
                .expect("tcp");
            let name = rustls::pki_types::ServerName::try_from(host.to_string()).unwrap();
            let t = std::time::Instant::now();
            let tls = tokio_rustls::TlsConnector::from(cfg.clone())
                .connect(name, tcp)
                .await
                .expect("tls");
            let took = t.elapsed();
            let (_, c) = tls.get_ref();
            let group = c.negotiated_key_exchange_group().map(|g| g.name());
            println!(
                "{host}: {:?}, {:?}, {group:?}, handshake {took:?}",
                c.protocol_version(),
                c.negotiated_cipher_suite().map(|s| s.suite())
            );
            if host == server {
                assert_eq!(group, Some(rustls::NamedGroup::X25519MLKEM768));
            }
        }
    });
}
