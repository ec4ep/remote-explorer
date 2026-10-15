//! Contract suite of SPEC-channel CH3, run against every [`Channel`]: the in-memory depot, the
//! real depot in process, and the real depot through the HTTP client. Expectations come from the
//! spec, never from running one implementation to grade another.
use crate::{
    Channel, ChannelError, Created, Opened,
    proto::{ByteRange, ChangeOp, Digest, MAX_PAGE, MAX_SMALL_OBJECT, ObjectName, Prefix},
};

/// A failed expectation, with what was expected.
pub type Verdict = Result<(), String>;

macro_rules! ensure {
    ($cond:expr, $($what:tt)+) => {
        if !$cond {
            return Err(format!($($what)+));
        }
    };
}

fn name(text: &str) -> Result<ObjectName, String> {
    ObjectName::parse(text).map_err(|e| format!("bad test name {text}: {e}"))
}

/// Every check, on a fresh depot shared by the trust root and two members `a` and `b`.
pub async fn run_all<C: Channel>(root: &C, a: &C, b: &C) -> Verdict {
    create_is_create_only(a, b).await?;
    upload_sessions_resume_and_commit_atomically(a, b).await?;
    reads_honour_ranges(a).await?;
    list_pages_by_prefix(a).await?;
    feed_has_every_create_and_delete(a, b).await?;
    delete_checks_digest_and_author(root, a, b).await?;
    Ok(())
}

pub async fn create_is_create_only<C: Channel>(a: &C, b: &C) -> Verdict {
    let n = name("ct/create/one")?;
    let first = a
        .create(&n, b"v1")
        .await
        .map_err(|e| format!("create: {e}"))?;
    ensure!(first.fresh, "a first create is fresh");
    let again = b.create(&n, b"v1").await;
    ensure!(
        again
            == Ok(Created {
                seq: first.seq,
                fresh: false
            }),
        "same bytes again is a no-op retry: {again:?}"
    );
    let other = b.create(&n, b"v2").await;
    ensure!(
        other == Err(ChannelError::AlreadyExists),
        "other bytes under a taken name: {other:?}"
    );
    let big = vec![0; MAX_SMALL_OBJECT + 1];
    let too_big = a.create(&name("ct/create/big")?, &big).await;
    ensure!(
        too_big == Err(ChannelError::TooLarge),
        "create above the small limit: {too_big:?}"
    );
    let empty = a.create(&name("ct/create/empty")?, b"").await;
    ensure!(empty.is_ok_and(|c| c.fresh), "an empty object is allowed");
    Ok(())
}

pub async fn upload_sessions_resume_and_commit_atomically<C: Channel>(a: &C, b: &C) -> Verdict {
    let n = name("ct/upload/big")?;
    let data: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
    let digest = Digest::of(&data);
    let Ok(Opened::Session(id)) = a.open_upload(&n, data.len() as u64, digest).await else {
        return Err("open_upload gives a session".into());
    };
    ensure!(
        a.put_chunk(id, 0, &data[..400]).await == Ok(400),
        "first chunk"
    );
    // A resent chunk at a stale offset stores nothing and reports where to resume.
    ensure!(
        a.put_chunk(id, 0, &data[..400]).await == Ok(400),
        "stale offset is ignored"
    );
    ensure!(a.upload_offset(id).await == Ok(400), "offset query");
    // Another device cannot write into or commit this session.
    ensure!(
        b.put_chunk(id, 400, &data[400..]).await == Err(ChannelError::Forbidden),
        "foreign put"
    );
    ensure!(
        b.commit_upload(id).await == Err(ChannelError::Forbidden),
        "foreign commit"
    );
    ensure!(
        a.commit_upload(id).await == Err(ChannelError::Conflict),
        "commit before the last byte"
    );
    ensure!(
        a.get(&n, None).await == Err(ChannelError::NotFound),
        "nothing is visible before commit"
    );
    ensure!(
        a.put_chunk(id, 400, &data[400..]).await == Ok(1000),
        "last chunk"
    );
    ensure!(
        a.put_chunk(id, 1000, b"x").await == Err(ChannelError::Limit),
        "past the declared size"
    );
    let created = a
        .commit_upload(id)
        .await
        .map_err(|e| format!("commit: {e}"))?;
    ensure!(created.fresh, "commit publishes");
    let back = a.get(&n, None).await.map_err(|e| format!("get: {e}"))?;
    ensure!(
        back.bytes == data && back.digest == digest && back.size == 1000,
        "round trip"
    );
    ensure!(
        a.upload_offset(id).await == Err(ChannelError::NotFound),
        "a committed session is gone"
    );
    // Same name and digest again: present, nothing to send.
    let present = b.open_upload(&n, 1000, digest).await;
    ensure!(
        present
            == Ok(Opened::Present(Created {
                seq: created.seq,
                fresh: false
            })),
        "present: {present:?}"
    );
    // Bytes that do not match the declared digest are never published.
    let bad = name("ct/upload/bad")?;
    let Ok(Opened::Session(id)) = a.open_upload(&bad, 3, Digest::of(b"abc")).await else {
        return Err("second session".into());
    };
    ensure!(
        a.put_chunk(id, 0, b"abd").await == Ok(3),
        "bad bytes accepted for now"
    );
    ensure!(
        a.commit_upload(id).await == Err(ChannelError::Conflict),
        "digest mismatch at commit"
    );
    ensure!(
        a.get(&bad, None).await == Err(ChannelError::NotFound),
        "mismatched bytes are not published"
    );
    Ok(())
}

pub async fn reads_honour_ranges<C: Channel>(a: &C) -> Verdict {
    let n = name("ct/range/obj")?;
    a.create(&n, b"0123456789")
        .await
        .map_err(|e| format!("create: {e}"))?;
    let range = |s, e| ByteRange::new(s, e).map_err(|e| format!("range: {e}"));
    let mid = a
        .get(&n, Some(range(2, 4)?))
        .await
        .map_err(|e| format!("get: {e}"))?;
    ensure!(
        mid.bytes == b"234" && mid.size == 10,
        "a closed range: {mid:?}"
    );
    let tail = a
        .get(&n, Some(range(8, 100)?))
        .await
        .map_err(|e| format!("get: {e}"))?;
    ensure!(
        tail.bytes == b"89",
        "a range past the end is cut at the end"
    );
    let past = a.get(&n, Some(range(10, 12)?)).await;
    ensure!(
        past == Err(ChannelError::RangeNotSatisfiable),
        "a range starting past the end: {past:?}"
    );
    let missing = a.get(&name("ct/range/none")?, None).await;
    ensure!(missing == Err(ChannelError::NotFound), "missing object");
    Ok(())
}

pub async fn list_pages_by_prefix<C: Channel>(a: &C) -> Verdict {
    for i in 0..5 {
        a.create(&name(&format!("ct/list/p/{i}"))?, &[i])
            .await
            .map_err(|e| format!("create: {e}"))?;
    }
    a.create(&name("ct/list/q/0")?, b"q")
        .await
        .map_err(|e| format!("create: {e}"))?;
    let prefix = Prefix::parse("ct/list/p/").map_err(|e| format!("prefix: {e}"))?;
    let all = a
        .list(&prefix, None)
        .await
        .map_err(|e| format!("list: {e}"))?;
    let names: Vec<&str> = all.iter().map(|e| e.name.as_str()).collect();
    ensure!(
        names
            == [
                "ct/list/p/0",
                "ct/list/p/1",
                "ct/list/p/2",
                "ct/list/p/3",
                "ct/list/p/4"
            ],
        "by name: {names:?}"
    );
    ensure!(
        all.iter().all(
            |e| e.size == 1 && e.digest == Digest::of(&[e.name.as_str().as_bytes()[10] - b'0'])
        ),
        "sizes and digests"
    );
    let after = a
        .list(&prefix, Some(&all[2].name))
        .await
        .map_err(|e| format!("list: {e}"))?;
    ensure!(
        after.len() == 2 && after[0].name == all[3].name,
        "after a name"
    );
    ensure!(all.len() <= MAX_PAGE, "page bound");
    Ok(())
}

pub async fn feed_has_every_create_and_delete<C: Channel>(a: &C, b: &C) -> Verdict {
    let start = a
        .changes(0, MAX_PAGE)
        .await
        .map_err(|e| format!("changes: {e}"))?
        .head;
    let n = name("ct/feed/x")?;
    let created = b
        .create(&n, b"x")
        .await
        .map_err(|e| format!("create: {e}"))?;
    b.delete(&n, Digest::of(b"x"))
        .await
        .map_err(|e| format!("delete: {e}"))?;
    let page = a
        .changes(start, MAX_PAGE)
        .await
        .map_err(|e| format!("changes: {e}"))?;
    ensure!(
        page.head == start + 2,
        "head moves by one per create and per delete: {}",
        page.head
    );
    let ops: Vec<(u64, ChangeOp)> = page.changes.iter().map(|c| (c.seq, c.op)).collect();
    ensure!(
        ops == [
            (start + 1, ChangeOp::Created),
            (start + 2, ChangeOp::Deleted)
        ],
        "feed: {ops:?}"
    );
    ensure!(
        page.changes
            .iter()
            .all(|c| c.entry.name == n && c.entry.seq == created.seq),
        "entries name the object"
    );
    let one = a
        .changes(start, 1)
        .await
        .map_err(|e| format!("changes: {e}"))?;
    ensure!(one.changes.len() == 1 && one.head == start + 2, "limit");
    let none = a
        .changes(start + 2, MAX_PAGE)
        .await
        .map_err(|e| format!("changes: {e}"))?;
    ensure!(none.changes.is_empty(), "nothing after the head");
    // A deleted name is never reused.
    ensure!(
        a.create(&n, b"x").await == Err(ChannelError::AlreadyExists),
        "deleted name stays taken"
    );
    Ok(())
}

pub async fn delete_checks_digest_and_author<C: Channel>(root: &C, a: &C, b: &C) -> Verdict {
    let n = name("ct/delete/obj")?;
    a.create(&n, b"mine")
        .await
        .map_err(|e| format!("create: {e}"))?;
    ensure!(
        a.delete(&n, Digest::of(b"other")).await == Err(ChannelError::Conflict),
        "wrong digest"
    );
    ensure!(
        b.delete(&n, Digest::of(b"mine")).await == Err(ChannelError::Forbidden),
        "not the creator"
    );
    ensure!(a.get(&n, None).await.is_ok(), "still there");
    let m = name("ct/delete/by-root")?;
    a.create(&m, b"a's")
        .await
        .map_err(|e| format!("create: {e}"))?;
    ensure!(
        root.delete(&m, Digest::of(b"a's")).await == Ok(()),
        "the trust root may delete"
    );
    ensure!(
        a.delete(&n, Digest::of(b"mine")).await == Ok(()),
        "the creator may delete"
    );
    ensure!(a.get(&n, None).await == Err(ChannelError::NotFound), "gone");
    ensure!(
        a.delete(&n, Digest::of(b"mine")).await == Err(ChannelError::NotFound),
        "twice"
    );
    Ok(())
}
