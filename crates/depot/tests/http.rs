#![cfg(test)]
//! The real depot over HTTP on loopback, with real device identities: the contract suite passes
//! through the signed client, and every security case of SPEC-channel "Kiểm" is refused.
use cpfs_channel::{
    Channel, ChannelError, Connector, DepotClient, Host, HttpClient, HttpRequest, Method,
    NetConfig, NetProfile, contract,
    proto::{Auth, Digest, MAX_SMALL_OBJECT, ObjectName, Signer, hex, signing_string},
};
use cpfs_core_types::{DeviceId, DeviceKind, FakeClock, MonoTime, WallTime};
use cpfs_depot::{Depot, Gate, Limits, Store, serve};
use cpfs_identity_crypto::{Identity, Member, MemberStatus, TrustState, sign_trust_list};
use hyper::header::{HeaderName, HeaderValue};
use std::{sync::Arc, time::Duration};
use tokio::{net::TcpListener, sync::watch};

const HOST: &str = "depot.example.org";
const START_MS: i64 = 1_760_000_000_000;

struct Device(Identity);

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

struct World {
    port: u16,
    server_clock: Arc<FakeClock>,
    root: Identity,
    a: Identity,
    b: Identity,
    _stop: watch::Sender<bool>,
}

fn member(id: &Identity, kind: DeviceKind, status: MemberStatus) -> Member {
    Member {
        public: id.public(),
        kind,
        status,
    }
}

impl World {
    async fn start(limits: Limits) -> Self {
        let root = Identity::generate().unwrap();
        let (a, b) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let server_clock = clock_at(START_MS);
        let store = Arc::new(Store::in_memory(root.public().device_id(), u64::MAX).unwrap());
        let gate = Gate::new(HOST, root.public(), limits);
        let depot = Arc::new(Depot {
            store,
            gate,
            clock: server_clock.clone(),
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
        let signer: Arc<dyn Signer> =
            Arc::new(Device(Identity::from_secrets(export(who).0, export(who).1)));
        DepotClient::new(
            self.http(),
            Host::parse(HOST).unwrap(),
            signer,
            clock_at(ms),
        )
    }

    fn client(&self, who: &Identity) -> DepotClient<HttpClient> {
        self.client_at(who, START_MS)
    }

    /// The root publishes the next trust list.
    async fn publish(&self, prior: &mut TrustState, n: u64, members: &[Member]) {
        let bytes = sign_trust_list(&self.root, prior, members).unwrap();
        prior.apply(&bytes).unwrap();
        let name = ObjectName::parse(&format!("trust/tl-{n}")).unwrap();
        self.client(&self.root).create(&name, &bytes).await.unwrap();
    }

    async fn with_members(limits: Limits) -> (Self, TrustState) {
        let world = Self::start(limits).await;
        let mut trust = TrustState::for_root(&world.root);
        let members = sorted(vec![
            member(&world.root, DeviceKind::Ubuntu, MemberStatus::Active),
            member(&world.a, DeviceKind::Windows, MemberStatus::Active),
            member(&world.b, DeviceKind::Android, MemberStatus::Active),
        ]);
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
        let message = signing_string(HOST, method.as_str(), target, &digest, ts, &nonce);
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

fn export(id: &Identity) -> ([u8; 32], [u8; 32]) {
    let secrets = id.export_secrets();
    (
        secrets[..32].try_into().unwrap(),
        secrets[32..].try_into().unwrap(),
    )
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

#[tokio::test(flavor = "current_thread")]
async fn the_depot_passes_the_contract_over_signed_http() {
    let (world, _) = World::with_members(Limits::default()).await;
    let (root, a, b) = (
        world.client(&world.root),
        world.client(&world.a),
        world.client(&world.b),
    );
    contract::run_all(&root, &a, &b).await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn unsigned_forged_stale_and_replayed_requests_are_refused() {
    let (world, _) = World::with_members(Limits::default()).await;
    let http = world.http();
    let target = "/v1/changes?after=0&limit=10";
    // Unsigned.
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
    // A device no trust list names.
    let stranger = Identity::generate().unwrap();
    let c = world.client(&stranger);
    assert_eq!(c.changes(0, 10).await, Err(ChannelError::Unauthorized));
    // The client itself, with a clock 11 minutes off.
    let skewed = world.client_at(&world.a, START_MS + 11 * 60 * 1000);
    assert_eq!(skewed.changes(0, 10).await, Err(ChannelError::Unauthorized));
    // Health needs nothing and says nothing.
    let mut health = world.raw(&world.a, Method::Get, "/v1/health", b"", START_MS, [7; 16]);
    health.headers.clear();
    assert_eq!(http.send(health).await.unwrap().status, 200);
}

#[tokio::test(flavor = "current_thread")]
async fn trust_lists_are_root_only_sequential_and_revoke_at_once() {
    let (world, mut trust) = World::with_members(Limits::default()).await;
    let (a, b) = (world.client(&world.a), world.client(&world.b));
    let doc = name("it/doc");
    b.create(&doc, b"b's").await.unwrap();
    // A member cannot publish a trust list, even a valid one.
    let next = sign_trust_list(
        &world.root,
        &trust,
        &sorted(vec![
            member(&world.root, DeviceKind::Ubuntu, MemberStatus::Active),
            member(&world.a, DeviceKind::Windows, MemberStatus::Active),
            member(&world.b, DeviceKind::Android, MemberStatus::Revoked),
        ]),
    )
    .unwrap();
    assert_eq!(
        a.create(&name("trust/tl-2"), &next).await,
        Err(ChannelError::Forbidden)
    );
    // The root cannot skip a number or publish garbage.
    let root = world.client(&world.root);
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
    // Revoking b takes effect on b's very next request.
    world
        .publish(
            &mut trust,
            2,
            &sorted(vec![
                member(&world.root, DeviceKind::Ubuntu, MemberStatus::Active),
                member(&world.a, DeviceKind::Windows, MemberStatus::Active),
                member(&world.b, DeviceKind::Android, MemberStatus::Revoked),
            ]),
        )
        .await;
    assert_eq!(
        b.get(&doc, None).await.map(|f| f.bytes),
        Err(ChannelError::Unauthorized)
    );
    assert_eq!(
        a.get(&doc, None).await.map(|f| f.bytes),
        Ok(b"b's".to_vec())
    );
    // Uploads never target the guarded prefixes.
    assert_eq!(
        root.open_upload(&name("trust/tl-3"), 10, Digest::of(b"x"))
            .await,
        Err(ChannelError::Forbidden)
    );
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
        let response = http.send(send(method, target, b"")).await.unwrap();
        assert_eq!(response.status, 400, "{target}");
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
    // A create whose cpfs-sha256 does not match its body.
    let mut lying = send(Method::Put, "/v1/o/it/x", b"body");
    lying.headers.push((
        HeaderName::from_static("cpfs-sha256"),
        HeaderValue::from_str(&Digest::of(b"other").hex()).unwrap(),
    ));
    assert_eq!(http.send(lying).await.unwrap().status, 400);
    // Too large for a create: refused while reading, nothing stored.
    let a = world.client(&world.a);
    assert_eq!(
        a.create(&name("it/big"), &vec![0; MAX_SMALL_OBJECT + 1])
            .await,
        Err(ChannelError::TooLarge)
    );
    assert_eq!(
        a.get(&name("it/big"), None).await,
        Err(ChannelError::NotFound)
    );
    // Members publish join tickets only in the ticket shape.
    assert_eq!(
        a.create(&name("join/inv/request"), b"x").await,
        Err(ChannelError::BadRequest)
    );
    assert_eq!(
        a.create(&name("join/inv/ticket"), b"short").await,
        Err(ChannelError::BadRequest)
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_join_request_needs_the_ticket_token_and_is_written_once() {
    let (world, _) = World::with_members(Limits::default()).await;
    let a = world.client(&world.a);
    let token = [9u8; 32];
    let mut ticket = Digest::of(&token).as_bytes().to_vec();
    ticket.extend_from_slice(&(START_MS + 60_000).to_be_bytes());
    a.create(&name("join/inv1/ticket"), &ticket).await.unwrap();
    let http = world.http();
    let join = |token: &[u8; 32], body: &[u8]| HttpRequest {
        method: Method::Post,
        host: Host::parse(HOST).unwrap(),
        path: "/v1/join/inv1".into(),
        headers: vec![(
            HeaderName::from_static("cpfs-join-token"),
            HeaderValue::from_str(&hex(token)).unwrap(),
        )],
        body: body.to_vec(),
        timeout: Duration::from_secs(10),
        max_body: 4096,
    };
    assert_eq!(
        http.send(join(&[8; 32], b"req")).await.unwrap().status,
        401,
        "wrong token"
    );
    assert_eq!(http.send(join(&token, b"req")).await.unwrap().status, 201);
    assert_eq!(
        http.send(join(&token, b"again")).await.unwrap().status,
        409,
        "once only"
    );
    // The inviter owns the request: it reads it, and may delete it.
    let request = name("join/inv1/request");
    assert_eq!(a.get(&request, None).await.unwrap().bytes, b"req");
    assert_eq!(a.delete(&request, Digest::of(b"req")).await, Ok(()));
    // An expired ticket opens nothing.
    let mut late = Digest::of(&token).as_bytes().to_vec();
    late.extend_from_slice(&(START_MS + 1_000).to_be_bytes());
    a.create(&name("join/inv2/ticket"), &late).await.unwrap();
    world.server_clock.advance(Duration::from_secs(2)).unwrap();
    let mut expired = join(&token, b"req");
    expired.path = "/v1/join/inv2".into();
    assert_eq!(http.send(expired).await.unwrap().status, 401);
    let mut unknown = join(&token, b"req");
    unknown.path = "/v1/join/none".into();
    assert_eq!(http.send(unknown).await.unwrap().status, 401);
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
    // Another device has its own budget (the root spent one on the trust list).
    assert!(world.client(&world.b).changes(0, 1).await.is_ok());
}

#[tokio::test(flavor = "current_thread")]
async fn whole_object_reads_above_one_chunk_must_use_ranges() {
    let (world, _) = World::with_members(Limits::default()).await;
    let a = world.client(&world.a);
    let data = vec![7u8; 17 * 1024 * 1024];
    let big = name("it/big-blob");
    let cpfs_channel::Opened::Session(id) = a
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
    let range =
        cpfs_channel::proto::ByteRange::new(16 * 1024 * 1024, 17 * 1024 * 1024 - 1).unwrap();
    assert_eq!(
        a.get(&big, Some(range)).await.unwrap().bytes.len(),
        1024 * 1024
    );
}
