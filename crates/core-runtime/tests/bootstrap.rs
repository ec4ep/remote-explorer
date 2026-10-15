#![cfg(test)]
//! Joining through the depot: the root publishes trust lists in order and every device follows
//! them; the hub wraps the item key to a member, who alone can take it.
use cpfs_channel::{Channel, memory::MemoryDepot, proto::ObjectName};
use cpfs_core_runtime::{
    Fleet, RuntimeError, fetch_item_key, follow_trust, publish_item_key, publish_trust_list,
};
use cpfs_core_types::{DeviceKind, SyncItemId};
use cpfs_identity_crypto::{EpochKey, Identity, Member, MemberStatus, Scope, TrustState};
use cpfs_index::{Batch, BatchId};
use cpfs_transfer::{Context, Keyring, keywrap_name, open_batch, seal_batch};

const ITEM: SyncItemId = SyncItemId::from_bytes([7; 16]);

fn members(ids: &[(&Identity, DeviceKind, MemberStatus)]) -> Vec<Member> {
    let mut v: Vec<Member> = ids
        .iter()
        .map(|(id, kind, status)| Member {
            public: id.public(),
            kind: *kind,
            status: *status,
        })
        .collect();
    v.sort_by(|x, y| {
        x.public
            .device_id()
            .as_bytes()
            .cmp(y.public.device_id().as_bytes())
    });
    v
}

#[tokio::test(flavor = "current_thread")]
async fn a_member_follows_the_trust_lists_and_takes_its_item_key() {
    let root = Identity::from_secrets([1; 32], [2; 32]);
    let member = Identity::from_secrets([3; 32], [4; 32]);
    let other = Identity::from_secrets([5; 32], [6; 32]);
    let depot = MemoryDepot::new(root.public().device_id());
    let (hub_channel, member_channel) = (
        depot.handle(root.public().device_id()),
        depot.handle(member.public().device_id()),
    );
    let mut hub_fleet = Fleet::new(root.public(), TrustState::for_root(&root));
    hub_fleet.set_hub(ITEM, 1, root.public().device_id());
    let active = MemberStatus::Active;
    let first = members(&[
        (&root, DeviceKind::Ubuntu, active),
        (&member, DeviceKind::Windows, active),
    ]);
    assert_eq!(
        publish_trust_list(&hub_channel, &root, &mut hub_fleet, &first).await,
        Ok(1)
    );
    // A second list adds another device.
    let second = members(&[
        (&root, DeviceKind::Ubuntu, active),
        (&member, DeviceKind::Windows, active),
        (&other, DeviceKind::Android, active),
    ]);
    assert_eq!(
        publish_trust_list(&hub_channel, &root, &mut hub_fleet, &second).await,
        Ok(2)
    );
    // A stray name under trust/ is not a list.
    hub_channel
        .create(&ObjectName::parse("trust/tl-007").unwrap(), b"x")
        .await
        .unwrap();
    let mut member_fleet = Fleet::new(root.public(), TrustState::for_public_root(root.public()));
    member_fleet.set_hub(ITEM, 1, root.public().device_id());
    assert_eq!(
        follow_trust(&member_channel, &mut member_fleet).await,
        Ok(2)
    );
    assert!(member_fleet.member(other.public().device_id()).is_some());
    // Nothing new: nothing changes.
    assert_eq!(
        follow_trust(&member_channel, &mut member_fleet).await,
        Ok(2)
    );

    // No key published yet.
    assert_eq!(
        fetch_item_key(&member_channel, &member, &mut member_fleet, ITEM, 1, 1).await,
        Ok(false)
    );
    let key =
        EpochKey::from_bytes(root.public().device_id(), Scope::Item(ITEM), 1, [9; 32]).unwrap();
    hub_fleet.add_key(Scope::Item(ITEM), 1, key);
    publish_item_key(&hub_channel, &root, &hub_fleet, ITEM, 1, &member.public())
        .await
        .unwrap();
    // Again (a lost reply): harmless.
    publish_item_key(&hub_channel, &root, &hub_fleet, ITEM, 1, &member.public())
        .await
        .unwrap();
    assert_eq!(
        fetch_item_key(&member_channel, &member, &mut member_fleet, ITEM, 1, 1).await,
        Ok(true)
    );
    // The member's key is the hub's: a batch it seals opens on the hub.
    let at = Context {
        root: root.public().device_id(),
        item: ITEM,
        epoch: 1,
        trust_n: 2,
    };
    let batch = Batch {
        id: BatchId::from_bytes([1; 16]),
        device: member.public().device_id(),
        applied_seq: 0,
        proposals: vec![],
    };
    let sealed = seal_batch(
        &member,
        member_fleet.key(Scope::Item(ITEM), 1).unwrap(),
        &at,
        &batch,
    )
    .unwrap();
    assert_eq!(
        open_batch(
            &sealed,
            &hub_fleet,
            ITEM,
            member.public().device_id(),
            batch.id
        ),
        Ok(batch)
    );
    // Another device cannot take the member's wrap, even when it is stored under its name.
    let wrap = hub_channel
        .get(
            &keywrap_name(ITEM, 1, member.public().device_id()).unwrap(),
            None,
        )
        .await
        .unwrap()
        .bytes;
    hub_channel
        .create(
            &keywrap_name(ITEM, 1, other.public().device_id()).unwrap(),
            &wrap,
        )
        .await
        .unwrap();
    let mut other_fleet = Fleet::new(root.public(), TrustState::for_public_root(root.public()));
    other_fleet.set_hub(ITEM, 1, root.public().device_id());
    follow_trust(&depot.handle(other.public().device_id()), &mut other_fleet)
        .await
        .unwrap();
    assert!(matches!(
        fetch_item_key(
            &depot.handle(other.public().device_id()),
            &other,
            &mut other_fleet,
            ITEM,
            1,
            1
        )
        .await,
        Err(RuntimeError::Transfer(_))
    ));
    // Without a hub for the term, no key is taken.
    let mut no_hub = Fleet::new(root.public(), TrustState::for_public_root(root.public()));
    assert_eq!(
        fetch_item_key(&member_channel, &member, &mut no_hub, ITEM, 1, 1).await,
        Err(RuntimeError::MissingKey)
    );
    // The hub cannot wrap a key it does not hold.
    assert_eq!(
        publish_item_key(&hub_channel, &root, &hub_fleet, ITEM, 2, &member.public()).await,
        Err(RuntimeError::MissingKey)
    );
}
