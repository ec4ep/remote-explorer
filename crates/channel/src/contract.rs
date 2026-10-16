//! Contract suite of SPEC-channel CH3, run against every [`Channel`]: the in-memory depot, the
//! real depot in process, and the real depot through the HTTP client. Expectations come from the
//! spec, never from running one implementation to grade another.
//!
//! Names come from a `names` function, because the HTTP depot lets each device write only its
//! own namespace (`dev/<device>/…`); stores without a gate take flat names.
use crate::{
    CHUNK_GRANULARITY, Channel, ChannelError, Created, Opened,
    proto::{ByteRange, ChangeOp, Digest, MAX_PAGE, MAX_SMALL_OBJECT, ObjectName, Prefix},
};

/// Upload sessions a device has open at most (SPEC-channel).
const MAX_SESSIONS: usize = 16;

/// A failed expectation, with what was expected.
pub type Verdict = Result<(), String>;

/// The three devices of the suite.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Who {
    Root,
    A,
    B,
}

/// The object name `who` writes for `suffix`.
pub type Names<'a> = &'a (dyn Fn(Who, &str) -> String + Sync);

/// Flat names, for stores without a gate.
pub fn flat(_: Who, suffix: &str) -> String {
    format!("ct/{suffix}")
}

macro_rules! ensure {
    ($cond:expr, $($what:tt)+) => {
        if !$cond {
            return Err(format!($($what)+));
        }
    };
}

fn name(names: Names<'_>, who: Who, suffix: &str) -> Result<ObjectName, String> {
    let text = names(who, suffix);
    ObjectName::parse(&text).map_err(|e| format!("bad test name {text}: {e}"))
}

/// Every check, on a fresh depot shared by the trust root and two members `a` and `b`.
pub async fn run_all<C: Channel>(root: &C, a: &C, b: &C, names: Names<'_>) -> Verdict {
    create_is_create_only(a, names).await?;
    upload_sessions_resume_and_commit_atomically(a, b, names).await?;
    reads_honour_ranges(a, names).await?;
    list_pages_by_prefix(a, names).await?;
    feed_has_every_create_and_delete(a, b, names).await?;
    delete_checks_digest_and_author(root, a, b, names).await?;
    Ok(())
}

pub async fn create_is_create_only<C: Channel>(a: &C, names: Names<'_>) -> Verdict {
    let n = name(names, Who::A, "create/one")?;
    let first = a
        .create(&n, b"v1")
        .await
        .map_err(|e| format!("create: {e}"))?;
    ensure!(first.fresh, "a first create is fresh");
    let again = a.create(&n, b"v1").await;
    ensure!(
        again
            == Ok(Created {
                seq: first.seq,
                fresh: false
            }),
        "same bytes again is a no-op retry: {again:?}"
    );
    let other = a.create(&n, b"v2").await;
    ensure!(
        other == Err(ChannelError::AlreadyExists),
        "other bytes under a taken name: {other:?}"
    );
    let big = vec![0; MAX_SMALL_OBJECT + 1];
    let too_big = a.create(&name(names, Who::A, "create/big")?, &big).await;
    ensure!(
        too_big == Err(ChannelError::TooLarge),
        "create above the small limit: {too_big:?}"
    );
    let empty = a.create(&name(names, Who::A, "create/empty")?, b"").await;
    ensure!(empty.is_ok_and(|c| c.fresh), "an empty object is allowed");
    Ok(())
}

pub async fn upload_sessions_resume_and_commit_atomically<C: Channel>(
    a: &C,
    b: &C,
    names: Names<'_>,
) -> Verdict {
    let n = name(names, Who::A, "upload/big")?;
    let step = CHUNK_GRANULARITY as usize;
    let data: Vec<u8> = (0..(step + 1000) as u32).map(|i| (i % 251) as u8).collect();
    let (size, digest) = (data.len() as u64, Digest::of(&data));
    let Ok(Opened::Session(id)) = a.open_upload(&n, size, digest).await else {
        return Err("open_upload gives a session".into());
    };
    ensure!(
        a.put_chunk(id, 0, &data[..400]).await == Err(ChannelError::Limit),
        "a small chunk that is not the last"
    );
    ensure!(
        a.put_chunk(id, 0, &data[..step]).await == Ok(step as u64),
        "first chunk"
    );
    // A resent chunk at a stale offset stores nothing and reports where to resume.
    ensure!(
        a.put_chunk(id, 0, &data[..step]).await == Ok(step as u64),
        "stale offset is ignored"
    );
    ensure!(a.upload_offset(id).await == Ok(step as u64), "offset query");
    // The same upload asked again (a sender that restarted) resumes the open session.
    let again = a.open_upload(&n, size, digest).await;
    ensure!(
        again == Ok(Opened::Session(id)),
        "the same upload again gives its open session: {again:?}"
    );
    ensure!(
        a.upload_offset(id).await == Ok(step as u64),
        "nothing is lost by asking again"
    );
    // Other bytes under the same name replace the earlier attempt.
    let other = Digest::of(b"other");
    let Ok(Opened::Session(replaced)) = a.open_upload(&n, 5, other).await else {
        return Err("an upload with other bytes under the name opens".into());
    };
    ensure!(replaced != id, "a new session for other bytes");
    ensure!(
        a.upload_offset(id).await == Err(ChannelError::NotFound),
        "the earlier attempt is gone"
    );
    let Ok(Opened::Session(id)) = a.open_upload(&n, size, digest).await else {
        return Err("the first bytes again".into());
    };
    ensure!(
        a.put_chunk(id, 0, &data[..step]).await == Ok(step as u64),
        "first chunk again"
    );
    // Another device cannot write into or commit this session.
    ensure!(
        b.put_chunk(id, step as u64, &data[step..]).await == Err(ChannelError::Forbidden),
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
        a.put_chunk(id, step as u64, &data[step..]).await == Ok(size),
        "last chunk"
    );
    ensure!(
        a.put_chunk(id, size, b"x").await == Err(ChannelError::Limit),
        "past the declared size"
    );
    let created = a
        .commit_upload(id)
        .await
        .map_err(|e| format!("commit: {e}"))?;
    ensure!(created.fresh, "commit publishes");
    let back = a.get(&n, None).await.map_err(|e| format!("get: {e}"))?;
    ensure!(
        back.bytes == data && back.digest == digest && back.size == size,
        "round trip"
    );
    ensure!(
        a.upload_offset(id).await == Err(ChannelError::NotFound),
        "a committed session is gone"
    );
    // Same name and digest again: present, nothing to send.
    let present = a.open_upload(&n, size, digest).await;
    ensure!(
        present
            == Ok(Opened::Present(Created {
                seq: created.seq,
                fresh: false
            })),
        "present: {present:?}"
    );
    // At the session limit the device's oldest session makes room for a new one.
    let mut opened = Vec::new();
    for i in 0..=MAX_SESSIONS {
        let n = name(names, Who::A, &format!("upload/many-{i}"))?;
        match a.open_upload(&n, 3, Digest::of(b"abc")).await {
            Ok(Opened::Session(s)) => opened.push(s),
            other => return Err(format!("session {i} at the limit: {other:?}")),
        }
    }
    ensure!(
        a.upload_offset(opened[0]).await == Err(ChannelError::NotFound),
        "the oldest session made room"
    );
    ensure!(
        a.upload_offset(opened[MAX_SESSIONS]).await == Ok(0),
        "the newest is open"
    );
    // Bytes that do not match the declared digest are never published.
    let bad = name(names, Who::A, "upload/bad")?;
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

pub async fn reads_honour_ranges<C: Channel>(a: &C, names: Names<'_>) -> Verdict {
    let n = name(names, Who::A, "range/obj")?;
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
    let whole = a
        .get(&n, Some(range(0, u64::MAX)?))
        .await
        .map_err(|e| format!("get: {e}"))?;
    ensure!(
        whole.bytes == b"0123456789",
        "an open-ended range never overflows"
    );
    let past = a.get(&n, Some(range(10, 12)?)).await;
    ensure!(
        past == Err(ChannelError::RangeNotSatisfiable),
        "a range starting past the end: {past:?}"
    );
    let missing = a.get(&name(names, Who::A, "range/none")?, None).await;
    ensure!(missing == Err(ChannelError::NotFound), "missing object");
    Ok(())
}

pub async fn list_pages_by_prefix<C: Channel>(a: &C, names: Names<'_>) -> Verdict {
    for i in 0..5u8 {
        a.create(&name(names, Who::A, &format!("list/p/{i}"))?, &[i])
            .await
            .map_err(|e| format!("create: {e}"))?;
    }
    a.create(&name(names, Who::A, "list/q/0")?, b"q")
        .await
        .map_err(|e| format!("create: {e}"))?;
    let prefix_text = names(Who::A, "list/p/");
    let prefix = Prefix::parse(&prefix_text).map_err(|e| format!("prefix: {e}"))?;
    let all = a
        .list(&prefix, None)
        .await
        .map_err(|e| format!("list: {e}"))?;
    let expected: Vec<String> = (0..5)
        .map(|i| names(Who::A, &format!("list/p/{i}")))
        .collect();
    let got: Vec<&str> = all.iter().map(|e| e.name.as_str()).collect();
    ensure!(got == expected, "by name: {got:?}");
    ensure!(
        all.iter()
            .enumerate()
            .all(|(i, e)| e.size == 1 && e.digest == Digest::of(&[i as u8])),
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

pub async fn feed_has_every_create_and_delete<C: Channel>(
    a: &C,
    b: &C,
    names: Names<'_>,
) -> Verdict {
    let start = a
        .changes(0, MAX_PAGE)
        .await
        .map_err(|e| format!("changes: {e}"))?
        .head;
    let n = name(names, Who::B, "feed/x")?;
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
        b.create(&n, b"x").await == Err(ChannelError::AlreadyExists),
        "deleted name stays taken"
    );
    Ok(())
}

pub async fn delete_checks_digest_and_author<C: Channel>(
    root: &C,
    a: &C,
    b: &C,
    names: Names<'_>,
) -> Verdict {
    let n = name(names, Who::A, "delete/obj")?;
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
    let m = name(names, Who::A, "delete/by-root")?;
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
