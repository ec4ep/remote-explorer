#![cfg(test)]
//! The real depot over HTTP on loopback, with real device identities: the contract suite passes
//! through the signed client, and every security case of SPEC-channel "Kiểm" and of the H6
//! review is refused.
use cpfs_channel::{
    Channel, ChannelError, Connector, DepotClient, Host, HttpClient, HttpRequest, Method,
    NetConfig, NetProfile, Opened,
    contract::{self, Who},
    proto::{Auth, ByteRange, Digest, MAX_SMALL_OBJECT, ObjectName, Signed, Signer, Verifier, hex},
};
use cpfs_core_types::{DeviceId, DeviceKind, FakeClock, MonoTime, WallTime};
use cpfs_depot::{Depot, Gate, Limits, LogLine, Store, serve};
use cpfs_identity_crypto::{Identity, Member, MemberStatus, TrustState, sign_trust_list};
use hyper::header::{HeaderName, HeaderValue};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, sync::watch};

const HOST: &str = "depot.example.org";
const START_MS: i64 = 1_760_000_000_000;

struct Device(Identity);

/// The depot key as a device pins it.
struct Pinned(cpfs_identity_crypto::PublicIdentity);

impl Verifier for Pinned {
    fn verify(&self, message: &[u8], signature: &[u8; 64]) -> bool {
        self.0.verify(message, signature).is_ok()
    }
}

impl Signer for Device {
    fn device(&self) -> DeviceId {
        self.0.public().device_id()
    }
    fn sign(&self, message: &[u8]) -> [u8; 64] {
        self.0.sign(message)
    }
}

fn clock_at(ms: i64) -> Arc<FakeClock> {
    Arc::new(FakeClock::new(
        WallTime::new(ms, 0).unwrap(),
        MonoTime::from_elapsed(Duration::ZERO),
    ))
}

fn copy(id: &Identity) -> Identity {
    let secrets = id.export_secrets();
    Identity::from_secrets(
        secrets[..32].try_into().unwrap(),
        secrets[32..].try_into().unwrap(),
    )
}

fn member(id: &Identity, kind: DeviceKind, status: MemberStatus) -> Member {
    Member {
        public: id.public(),
        kind,
        status,
    }
}

fn sorted(mut members: Vec<Member>) -> Vec<Member> {
    members.sort_by(|x, y| {
        x.public
            .device_id()
            .as_bytes()
            .cmp(y.public.device_id().as_bytes())
    });
    members
}

fn name(text: &str) -> ObjectName {
    ObjectName::parse(text).unwrap()
}

struct World {
    port: u16,
    server_clock: Arc<FakeClock>,
    root: Identity,
    a: Identity,
    b: Identity,
    log: Arc<Mutex<Vec<String>>>,
    _stop: watch::Sender<bool>,
    depot_key: Identity,
}

impl World {
    async fn start(limits: Limits) -> Self {
        let root = Identity::generate().unwrap();
        let (a, b) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let server_clock = clock_at(START_MS);
        let store = Arc::new(Store::in_memory(root.public().device_id(), u64::MAX).unwrap());
        let log = Arc::new(Mutex::new(Vec::new()));
        let depot_key = Identity::generate().unwrap();
        let sink = log.clone();
        let depot = Arc::new(Depot {
            store,
            gate: Gate::new(HOST, root.public(), limits),
            clock: server_clock.clone(),
            log: Some(Box::new(move |line: &LogLine<'_>| {
                sink.lock().unwrap().push(format!(
                    "{} {} {} {:?}",
                    line.route,
                    line.status,
                    line.code.unwrap_or("-"),
                    line.device
                ));
            })),
            key: copy(&depot_key),
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (stop, shutdown) = watch::channel(false);
        tokio::spawn(serve(listener, depot, shutdown));
        Self {
            port,
            server_clock,
            root,
            a,
            b,
            log,
            depot_key,
            _stop: stop,
        }
    }

    fn http(&self) -> HttpClient {
        let config = NetConfig::new(NetProfile::Open, None).unwrap();
        HttpClient::new(
            Connector::loopback(&config, self.port).unwrap(),
            clock_at(START_MS),
        )
    }

    fn client_at(&self, who: &Identity, ms: i64) -> DepotClient<HttpClient> {
        self.client_pinning(who, ms, &self.depot_key)
    }

    fn client_pinning(&self, who: &Identity, ms: i64, depot: &Identity) -> DepotClient<HttpClient> {
        let signer: Arc<dyn Signer> = Arc::new(Device(copy(who)));
        let pinned: Arc<dyn Verifier> = Arc::new(Pinned(depot.public()));
        DepotClient::new(
            self.http(),
            Host::parse(HOST).unwrap(),
            signer,
            pinned,
            clock_at(ms),
        )
    }

    fn client(&self, who: &Identity) -> DepotClient<HttpClient> {
        self.client_at(who, START_MS)
    }

    /// `dev/<device>/<suffix>`: the namespace `who` may write.
    fn own(&self, who: &Identity, suffix: &str) -> ObjectName {
        name(&format!("dev/{}/{suffix}", who.public().device_id()))
    }

    async fn publish(&self, prior: &mut TrustState, n: u64, members: &[Member]) {
        let bytes = sign_trust_list(&self.root, prior, members).unwrap();
        prior.apply(&bytes).unwrap();
        let name = name(&format!("trust/tl-{n}"));
        self.client(&self.root).create(&name, &bytes).await.unwrap();
    }

    fn members(&self, b: MemberStatus) -> Vec<Member> {
        sorted(vec![
            member(&self.root, DeviceKind::Ubuntu, MemberStatus::Active),
            member(&self.a, DeviceKind::Windows, MemberStatus::Active),
            member(&self.b, DeviceKind::Android, b),
        ])
    }

    async fn with_members(limits: Limits) -> (Self, TrustState) {
        let world = Self::start(limits).await;
        let mut trust = TrustState::for_root(&world.root);
        let members = world.members(MemberStatus::Active);
        world.publish(&mut trust, 1, &members).await;
        (world, trust)
    }

    /// A request signed by `who` with chosen fields, sent as is (to replay or tamper with).
    fn raw(
        &self,
        who: &Identity,
        method: Method,
        target: &str,
        body: &[u8],
        ts: i64,
        nonce: [u8; 16],
    ) -> HttpRequest {
        let digest = Digest::of(body);
        let message = Signed {
            host: HOST,
            method: method.as_str(),
            target,
            body: &digest,
            range: "",
            sha256: "",
            ts_ms: ts,
            nonce: &nonce,
        }
        .bytes();
        let auth = Auth {
            device: who.public().device_id(),
            ts_ms: ts,
            nonce,
            sig: who.sign(&message),
        };
        HttpRequest {
            method,
            host: Host::parse(HOST).unwrap(),
            path: target.to_owned(),
            headers: vec![(
                HeaderName::from_static("cpfs-auth"),
                HeaderValue::from_str(&auth.header()).unwrap(),
            )],
            body: body.to_vec(),
            timeout: Duration::from_secs(10),
            max_body: 1 << 20,
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn the_depot_passes_the_contract_over_signed_http() {
    let (world, _) = World::with_members(Limits::default()).await;
    let (root, a, b) = (
        world.client(&world.root),
        world.client(&world.a),
        world.client(&world.b),
    );
    let ids = [
        world.root.public().device_id(),
        world.a.public().device_id(),
        world.b.public().device_id(),
    ];
    let names = move |who: Who, suffix: &str| {
        let id = match who {
            Who::Root => ids[0],
            Who::A => ids[1],
            Who::B => ids[2],
        };
        format!("dev/{id}/ct/{suffix}")
    };
    contract::run_all(&root, &a, &b, &names).await.unwrap();
    // The log names routes and devices, never objects.
    let log = world.log.lock().unwrap();
    assert!(log.iter().any(|l| l.starts_with("create 201")));
    assert!(
        log.iter()
            .all(|l| !l.contains("ct/") && !l.contains("dev/")),
        "{log:?}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn unsigned_forged_stale_and_replayed_requests_are_refused() {
    let (world, _) = World::with_members(Limits::default()).await;
    let http = world.http();
    let target = "/v1/changes?after=0&limit=10";
    let mut unsigned = world.raw(&world.a, Method::Get, target, b"", START_MS, [1; 16]);
    unsigned.headers.clear();
    assert_eq!(http.send(unsigned).await.unwrap().status, 401);
    // Signed by a, claiming to be b.
    let mut forged = world.raw(&world.a, Method::Get, target, b"", START_MS, [2; 16]);
    let claimed = Auth::parse(forged.headers[0].1.to_str().unwrap()).unwrap();
    let as_b = Auth {
        device: world.b.public().device_id(),
        ..claimed
    };
    forged.headers[0].1 = HeaderValue::from_str(&as_b.header()).unwrap();
    assert_eq!(http.send(forged).await.unwrap().status, 401);
    // Signature over another target.
    let mut moved = world.raw(&world.a, Method::Get, target, b"", START_MS, [3; 16]);
    moved.path = "/v1/changes?after=5&limit=10".into();
    assert_eq!(http.send(moved).await.unwrap().status, 401);
    // An unsigned Range added on the way (H6 review, L2).
    let mut ranged = world.raw(&world.a, Method::Get, target, b"", START_MS, [8; 16]);
    ranged.headers.push((
        HeaderName::from_static("range"),
        HeaderValue::from_static("bytes=0-1"),
    ));
    assert_eq!(http.send(ranged).await.unwrap().status, 401);
    // Outside the clock window, both ways.
    let late = START_MS - 11 * 60 * 1000;
    assert_eq!(
        http.send(world.raw(&world.a, Method::Get, target, b"", late, [4; 16]))
            .await
            .unwrap()
            .status,
        401
    );
    let early = START_MS + 11 * 60 * 1000;
    assert_eq!(
        http.send(world.raw(&world.a, Method::Get, target, b"", early, [5; 16]))
            .await
            .unwrap()
            .status,
        401
    );
    // A replay of a request that was accepted.
    let fresh = world.raw(&world.a, Method::Get, target, b"", START_MS, [6; 16]);
    let again = world.raw(&world.a, Method::Get, target, b"", START_MS, [6; 16]);
    assert_eq!(http.send(fresh).await.unwrap().status, 200);
    let replayed = http.send(again).await.unwrap();
    assert_eq!(
        (replayed.status, replayed.header("cpfs-error")),
        (401, Some("channel.unauthorized"))
    );
    let stranger = Identity::generate().unwrap();
    assert_eq!(
        world.client(&stranger).changes(0, 10).await,
        Err(ChannelError::Unauthorized)
    );
    let skewed = world.client_at(&world.a, START_MS + 11 * 60 * 1000);
    assert_eq!(skewed.changes(0, 10).await, Err(ChannelError::Unauthorized));
    let mut health = world.raw(&world.a, Method::Get, "/v1/health", b"", START_MS, [7; 16]);
    health.headers.clear();
    assert_eq!(http.send(health).await.unwrap().status, 200);
}

/// H6 review, H1: an outsider's body is refused from the headers, before it is read.
#[tokio::test(flavor = "current_thread")]
async fn outsiders_are_refused_before_their_body_is_read() {
    let (world, _) = World::with_members(Limits::default()).await;
    let http = world.http();
    let stranger = Identity::generate().unwrap();
    // A body larger than any route allows: an outsider gets 401, not 413 (it was never read).
    let big = vec![0u8; 16 * 1024 * 1024 + 1];
    let put = "/v1/u/00000000000000000000000000000000?offset=0";
    let request = world.raw(&stranger, Method::Put, put, &big, START_MS, [1; 16]);
    assert_eq!(http.send(request).await.unwrap().status, 401);
    let mut unsigned = world.raw(&world.a, Method::Put, "/v1/o/x", &big, START_MS, [2; 16]);
    unsigned.headers.clear();
    assert_eq!(http.send(unsigned).await.unwrap().status, 401);
    // A member declaring too much is refused from Content-Length alone.
    let member = world.raw(&world.a, Method::Put, put, &big, START_MS, [3; 16]);
    let answer = http.send(member).await.unwrap();
    assert_eq!(
        (answer.status, answer.header("cpfs-error")),
        (413, Some("channel.too_large"))
    );
}

#[tokio::test(flavor = "current_thread")]
async fn trust_lists_are_root_only_sequential_and_revoke_at_once() {
    let (world, mut trust) = World::with_members(Limits::default()).await;
    let (a, b, root) = (
        world.client(&world.a),
        world.client(&world.b),
        world.client(&world.root),
    );
    let doc = world.own(&world.b, "doc");
    b.create(&doc, b"b's").await.unwrap();
    let revoking = world.members(MemberStatus::Revoked);
    let next = sign_trust_list(&world.root, &trust, &revoking).unwrap();
    assert_eq!(
        a.create(&name("trust/tl-2"), &next).await,
        Err(ChannelError::Forbidden)
    );
    assert_eq!(
        root.create(&name("trust/tl-3"), &next).await,
        Err(ChannelError::Conflict)
    );
    assert_eq!(
        root.create(&name("trust/tl-2"), b"garbage").await,
        Err(ChannelError::BadRequest)
    );
    assert_eq!(
        root.delete(&name("trust/tl-1"), Digest::of(b"x")).await,
        Err(ChannelError::Forbidden)
    );
    // b holds an open session when it is revoked.
    let Ok(Opened::Session(id)) = b
        .open_upload(&world.own(&world.b, "big"), 300_000, Digest::of(b"x"))
        .await
    else {
        panic!("session");
    };
    world.publish(&mut trust, 2, &revoking).await;
    // An identical retry of the published list is a no-op, not a conflict (H6 review, L3).
    assert!(!root.create(&name("trust/tl-2"), &next).await.unwrap().fresh);
    assert_eq!(
        b.get(&doc, None).await.map(|f| f.bytes),
        Err(ChannelError::Unauthorized)
    );
    assert_eq!(
        a.get(&doc, None).await.map(|f| f.bytes),
        Ok(b"b's".to_vec())
    );
    // The revoked device's session is gone with its bytes (H6 review, L6).
    assert_eq!(a.upload_offset(id).await, Err(ChannelError::NotFound));
    assert_eq!(
        root.open_upload(&name("trust/tl-3"), 10, Digest::of(b"x"))
            .await,
        Err(ChannelError::Forbidden)
    );
}

/// H6 review, M4: a member writes only its own namespace; `hub/` and `trust/` are the root's.
#[tokio::test(flavor = "current_thread")]
async fn each_writer_has_its_own_namespace() {
    let (world, _) = World::with_members(Limits::default()).await;
    let (a, root) = (world.client(&world.a), world.client(&world.root));
    for squat in [
        world.own(&world.b, "seg-1"),
        name("hub/log/seg-1"),
        name("it/seg-1"),
        name("dev/x/y"),
    ] {
        assert_eq!(
            a.create(&squat, b"x").await,
            Err(ChannelError::Forbidden),
            "{squat}"
        );
        assert_eq!(
            a.open_upload(&squat, 1, Digest::of(b"x")).await,
            Err(ChannelError::Forbidden),
            "{squat}"
        );
    }
    assert!(a.create(&world.own(&world.a, "seg-1"), b"x").await.is_ok());
    assert!(root.create(&name("hub/log/seg-1"), b"x").await.is_ok());
}

#[tokio::test(flavor = "current_thread")]
async fn hostile_paths_queries_and_bodies_are_refused_before_storage() {
    let (world, _) = World::with_members(Limits::default()).await;
    let http = world.http();
    let mut n = 10u8;
    let mut send = |method, target: &str, body: &[u8]| {
        n += 1;
        world.raw(&world.a, method, target, body, START_MS, [n; 16])
    };
    for (method, target) in [
        (Method::Get, "/v1/o/../trust/tl-1"),
        (Method::Get, "/v1/o/A"),
        (Method::Get, "/v1/o/a%2Fb"),
        (Method::Get, "/v1/list?prefix=a&prefix=b"),
        (Method::Get, "/v1/list?evil=1"),
        (Method::Get, "/v1/changes?after=-1"),
        (Method::Post, "/v1/u?name=a&size=1"),
        (Method::Put, "/v1/u/zz?offset=0"),
    ] {
        assert_eq!(
            http.send(send(method, target, b"")).await.unwrap().status,
            400,
            "{target}"
        );
    }
    for target in [
        "/v1/nothing",
        "/v2/o/a",
        "/v1/u/00000000000000000000000000000000/x",
    ] {
        assert_eq!(
            http.send(send(Method::Get, target, b""))
                .await
                .unwrap()
                .status,
            404,
            "{target}"
        );
    }
    let a = world.client(&world.a);
    let mine = world.own(&world.a, "x");
    // A cpfs-sha256 header added on the way: it is signed too (H6 review, L2).
    let mut lying = send(Method::Put, &format!("/v1/o/{mine}"), b"body");
    lying.headers.push((
        HeaderName::from_static("cpfs-sha256"),
        HeaderValue::from_str(&Digest::of(b"other").hex()).unwrap(),
    ));
    assert_eq!(http.send(lying).await.unwrap().status, 401);
    assert_eq!(
        a.create(&world.own(&world.a, "big"), &vec![0; MAX_SMALL_OBJECT + 1])
            .await,
        Err(ChannelError::TooLarge)
    );
    assert_eq!(
        a.get(&world.own(&world.a, "big"), None).await,
        Err(ChannelError::NotFound)
    );
    assert_eq!(
        a.create(&name("join/inv/request"), b"x").await,
        Err(ChannelError::BadRequest)
    );
    assert_eq!(
        a.create(&name("join/inv/ticket"), b"short").await,
        Err(ChannelError::BadRequest)
    );
}

fn ticket(token: &[u8; 32], expiry: i64) -> Vec<u8> {
    let mut bytes = Digest::of(token).as_bytes().to_vec();
    bytes.extend_from_slice(&expiry.to_be_bytes());
    bytes
}

fn join_request(invite: &str, token: &[u8; 32], body: &[u8]) -> HttpRequest {
    HttpRequest {
        method: Method::Post,
        host: Host::parse(HOST).unwrap(),
        path: format!("/v1/join/{invite}"),
        headers: vec![(
            HeaderName::from_static("cpfs-join-token"),
            HeaderValue::from_str(&hex(token)).unwrap(),
        )],
        body: body.to_vec(),
        timeout: Duration::from_secs(10),
        max_body: 4096,
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_join_request_needs_the_ticket_token_and_is_written_once() {
    let (world, mut trust) = World::with_members(Limits::default()).await;
    let (a, b) = (world.client(&world.a), world.client(&world.b));
    let token = [9u8; 32];
    a.create(
        &name("join/inv1/ticket"),
        &ticket(&token, START_MS + 60_000),
    )
    .await
    .unwrap();
    let http = world.http();
    assert_eq!(
        http.send(join_request("inv1", &[8; 32], b"req"))
            .await
            .unwrap()
            .status,
        401,
        "wrong token"
    );
    assert_eq!(
        http.send(join_request("inv1", &token, b"req"))
            .await
            .unwrap()
            .status,
        201
    );
    assert_eq!(
        http.send(join_request("inv1", &token, b"req"))
            .await
            .unwrap()
            .status,
        200,
        "identical retry"
    );
    assert_eq!(
        http.send(join_request("inv1", &token, b"again"))
            .await
            .unwrap()
            .status,
        409,
        "once only"
    );
    let request = name("join/inv1/request");
    assert_eq!(a.get(&request, None).await.unwrap().bytes, b"req");
    assert_eq!(a.delete(&request, Digest::of(b"req")).await, Ok(()));
    // Tickets live at most 7 days, and a member holds at most 8 (H6 review, M2).
    assert_eq!(
        a.create(
            &name("join/far/ticket"),
            &ticket(&token, START_MS + 8 * 86_400_000)
        )
        .await,
        Err(ChannelError::BadRequest)
    );
    assert_eq!(
        a.create(&name("join/past/ticket"), &ticket(&token, START_MS - 1))
            .await,
        Err(ChannelError::BadRequest)
    );
    for i in 0..7 {
        a.create(
            &name(&format!("join/many{i}/ticket")),
            &ticket(&token, START_MS + 60_000),
        )
        .await
        .unwrap();
    }
    assert_eq!(
        a.create(
            &name("join/many7/ticket"),
            &ticket(&token, START_MS + 60_000)
        )
        .await,
        Err(ChannelError::Limit)
    );
    // A ticket of a member revoked later opens nothing.
    b.create(
        &name("join/fromb/ticket"),
        &ticket(&token, START_MS + 60_000),
    )
    .await
    .unwrap();
    world
        .publish(&mut trust, 2, &world.members(MemberStatus::Revoked))
        .await;
    assert_eq!(
        http.send(join_request("fromb", &token, b"req"))
            .await
            .unwrap()
            .status,
        401
    );
    // An expired ticket, or none at all, opens nothing either.
    let root = world.client(&world.root);
    root.create(&name("join/inv2/ticket"), &ticket(&token, START_MS + 1_000))
        .await
        .unwrap();
    world.server_clock.advance(Duration::from_secs(2)).unwrap();
    assert_eq!(
        http.send(join_request("inv2", &token, b"req"))
            .await
            .unwrap()
            .status,
        401
    );
    assert_eq!(
        http.send(join_request("none", &token, b"req"))
            .await
            .unwrap()
            .status,
        401
    );
}

#[tokio::test(flavor = "current_thread")]
async fn each_device_has_a_request_budget() {
    let (world, _) = World::with_members(Limits {
        per_second: 0.0,
        burst: 3.0,
    })
    .await;
    let a = world.client(&world.a);
    for _ in 0..3 {
        a.changes(0, 1).await.unwrap();
    }
    assert_eq!(a.changes(0, 1).await, Err(ChannelError::RateLimited));
    assert!(world.client(&world.b).changes(0, 1).await.is_ok());
}

#[tokio::test(flavor = "current_thread")]
async fn whole_object_reads_above_one_chunk_must_use_ranges() {
    let (world, _) = World::with_members(Limits::default()).await;
    let a = world.client(&world.a);
    let data = vec![7u8; 17 * 1024 * 1024];
    let big = world.own(&world.a, "big-blob");
    let Opened::Session(id) = a
        .open_upload(&big, data.len() as u64, Digest::of(&data))
        .await
        .unwrap()
    else {
        panic!("session");
    };
    let mut offset = 0;
    for part in data.chunks(8 * 1024 * 1024) {
        offset = a.put_chunk(id, offset, part).await.unwrap();
    }
    a.commit_upload(id).await.unwrap();
    assert_eq!(a.get(&big, None).await, Err(ChannelError::TooLarge));
    // An open-ended range cannot slip past the cap by overflowing (H6 review, M1).
    assert_eq!(
        a.get(&big, Some(ByteRange::new(0, u64::MAX).unwrap()))
            .await,
        Err(ChannelError::TooLarge)
    );
    let range = ByteRange::new(16 * 1024 * 1024, 17 * 1024 * 1024 - 1).unwrap();
    assert_eq!(
        a.get(&big, Some(range)).await.unwrap().bytes.len(),
        1024 * 1024
    );
}

/// H7: a device believes only replies signed by the depot key it pinned.
#[tokio::test(flavor = "current_thread")]
async fn replies_are_signed_by_the_pinned_depot_key() {
    let (world, _) = World::with_members(Limits::default()).await;
    let impostor = Identity::generate().unwrap();
    let fooled = world.client_pinning(&world.a, START_MS, &impostor);
    assert_eq!(fooled.changes(0, 1).await, Err(ChannelError::Malformed));
    assert_eq!(
        fooled.create(&world.own(&world.a, "x"), b"x").await,
        Err(ChannelError::Malformed)
    );
    let raw = world.raw(
        &world.a,
        Method::Get,
        "/v1/changes?after=0&limit=1",
        b"",
        START_MS,
        [9; 16],
    );
    let response = world.http().send(raw).await.unwrap();
    assert_eq!(response.header("cpfs-reply").map(str::len), Some(128));
    assert!(world.client(&world.a).changes(0, 1).await.is_ok());
}
