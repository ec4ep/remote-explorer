//! The sync items besides the configured one (ADR-010 §6). The trust root lists them in its
//! summary; every device syncs those it has a folder for, each through a member and an index of
//! its own, exactly like the configured item. The root is the hub of every item: it makes the
//! key of an item when it first sees it listed, wraps every key to every active member, and
//! rotates them all when it revokes a device.
//!
//! Each round brings the running items in line with the list and the folders: an item whose key
//! has not reached this device yet waits for a later round; a problem with one item's folder is
//! that item's finding and never stops the others.
use super::{
    Agent, Client, EPOCH_MARK, FIRST_EPOCH, Here, TERM, copy, newest_epoch, number_mark,
    private_dir, save_epoch,
};
use crate::{GuardedDisk, Hub, Link, Member, RuntimeError, fetch_item_key, publish_item_key};
use cpfs_core_types::{Classify, DeviceId, DeviceKind, ErrorClass, SyncItemId};
use cpfs_identity_crypto::{EpochKey, MemberStatus, PublicIdentity, Scope};
use cpfs_index::Store;
use cpfs_platform_adapters::guarded_fs::GuardedRoot;
use cpfs_transfer::Keyring;
use std::path::{Path, PathBuf};

/// One more sync item this device takes part in.
pub(crate) struct Extra {
    item: SyncItemId,
    /// The epoch new content of this item is sealed under.
    epoch: u64,
    /// Its folder here, when this device syncs it.
    synced: Option<Synced>,
    /// On the root: the item's hub, its store, and the trust list it was built for.
    hub: Option<(Hub<Client>, Store, u64)>,
    /// What keeps this item from syncing here, for the status.
    problem: Option<String>,
}

struct Synced {
    path: PathBuf,
    member: Member<Client, GuardedDisk<Here>>,
    store: Store,
}

/// What the local UI shows of one extra item.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ItemStatus {
    pub item: SyncItemId,
    /// Its folder here, when this device syncs it.
    pub path: Option<PathBuf>,
    pub pending: usize,
    pub findings: Vec<String>,
}

fn store_dir(state: &Path, item: SyncItemId, part: &str) -> Result<PathBuf, RuntimeError> {
    let dir = state.join(item.to_string()).join(part);
    private_dir(&dir).map_err(|_| RuntimeError::Store(cpfs_index::StoreError::Io))?;
    Ok(dir)
}

impl Agent {
    /// The members of the active trust list, with their kinds.
    fn active_members(&self) -> Vec<(PublicIdentity, DeviceKind)> {
        self.fleet
            .trust()
            .members()
            .iter()
            .filter(|m| m.status == MemberStatus::Active)
            .map(|m| (m.public.clone(), m.kind))
            .collect()
    }

    /// The extra items' share of a round. Returns whether anything happened or is waiting.
    pub(super) async fn round_extras(&mut self) -> Result<bool, RuntimeError> {
        let Some(remote) = self.remote.clone() else {
            return Ok(false);
        };
        let primary = self.config.item;
        let attached = remote.attached();
        // On the root every listed item has a hub; elsewhere only the items with a folder here
        // are followed.
        let wanted: Vec<SyncItemId> = if self.is_root() {
            remote
                .items()
                .into_iter()
                .map(|i| i.id)
                .filter(|id| *id != primary)
                .collect()
        } else {
            attached.iter().map(|(item, _)| *item).collect()
        };
        self.extras.retain(|e| wanted.contains(&e.item));
        for item in &wanted {
            if !self.extras.iter().any(|e| e.item == *item) {
                self.add_extra(*item).await?;
            }
        }
        // A folder attached or detached since the last round.
        for i in 0..self.extras.len() {
            let item = self.extras[i].item;
            let folder = attached.iter().find(|(id, _)| *id == item).map(|(_, p)| p);
            let running = self.extras[i].synced.as_ref().map(|s| s.path.clone());
            match (folder, running) {
                (Some(path), None) => self.join(i, path.clone()),
                (None, Some(_)) => self.extras[i].synced = None,
                (Some(path), Some(running)) if *path != running => self.join(i, path.clone()),
                _ => {}
            }
        }
        let mut busy = false;
        for i in 0..self.extras.len() {
            busy |= self.round_extra(i).await?;
        }
        Ok(busy)
    }

    /// Starts following `item`: its keys (on the root, the first one if there is none yet) and,
    /// on the root, its hub.
    async fn add_extra(&mut self, item: SyncItemId) -> Result<(), RuntimeError> {
        let root = self.config.root.device_id();
        self.fleet.set_hub(item, TERM, root);
        // The newest epoch this device recorded for the item: its member's store, or the root's
        // hub store.
        let part = if self.is_root() { "hub" } else { "member" };
        let store = Store::open(&store_dir(&self.config.state_dir, item, part)?)?;
        let saved = number_mark(store.load_member(item)?.marks.get(EPOCH_MARK))
            .map_err(|_| RuntimeError::Store(cpfs_index::StoreError::Corrupt))?;
        let mut problem = None;
        let mut epoch = 0;
        for older in FIRST_EPOCH..=saved.unwrap_or(0) {
            fetch_item_key(
                &self.control,
                &self.identity,
                &mut self.fleet,
                item,
                older,
                TERM,
            )
            .await?;
        }
        let have = fetch_item_key(
            &self.control,
            &self.identity,
            &mut self.fleet,
            item,
            saved.unwrap_or(FIRST_EPOCH),
            TERM,
        )
        .await?;
        if have {
            epoch = newest_epoch(
                &self.control,
                &self.identity,
                &mut self.fleet,
                item,
                saved.unwrap_or(FIRST_EPOCH),
            )
            .await?;
        } else if self.is_root() && saved.is_none() {
            // A new item: the root makes its first key, wraps it to itself first (a wrap already
            // there would be another key of this epoch: never a second one), and records it.
            let key = EpochKey::generate(root, Scope::Item(item), FIRST_EPOCH)?;
            self.fleet.add_key(Scope::Item(item), FIRST_EPOCH, key);
            let me = self.identity.public();
            publish_item_key(
                &self.control,
                &self.identity,
                &self.fleet,
                item,
                FIRST_EPOCH,
                &me,
            )
            .await?;
            epoch = FIRST_EPOCH;
        } else {
            problem = Some("runtime.missing_key".to_owned());
        }
        let mut store = store;
        if epoch > 0 && Some(epoch) != saved {
            save_epoch(&mut store, item, epoch)?;
        }
        // Closed here: the member or the hub opens it again (`join`, `refresh_extra_hub`).
        drop(store);
        self.extras.push(Extra {
            item,
            epoch,
            synced: None,
            hub: None,
            problem,
        });
        Ok(())
    }

    fn hub_for(
        &self,
        item: SyncItemId,
        epoch: u64,
        store: &Store,
    ) -> Result<Hub<Client>, RuntimeError> {
        let devices: Vec<(DeviceId, DeviceKind)> = self
            .active_members()
            .iter()
            .map(|(p, k)| (p.device_id(), *k))
            .collect();
        Hub::new(
            Self::client(&self.config, &self.connector, &self.identity, &self.clock),
            copy(&self.identity),
            item,
            epoch,
            TERM,
            &devices,
            store,
        )
    }

    /// Opens the member of extra item `i` on `path`; a folder that cannot be opened is the
    /// item's problem, shown to the user, until it can.
    fn join(&mut self, i: usize, path: PathBuf) {
        let extra = &self.extras[i];
        if extra.epoch == 0 {
            return;
        }
        let opened = (|| -> Result<Synced, String> {
            let dir = store_dir(&self.config.state_dir, extra.item, "member")
                .map_err(|e| e.code().to_owned())?;
            let store = Store::open(&dir).map_err(|e| e.code().to_owned())?;
            let guarded = GuardedRoot::<Here>::open(&path, std::slice::from_ref(&path), extra.item)
                .map_err(|e| e.code().to_owned())?;
            let bin = guarded
                .open_trash(&self.config.home_trash)
                .map_err(|e| e.code().to_owned())?;
            let link = Link::new(
                Self::client(&self.config, &self.connector, &self.identity, &self.clock),
                copy(&self.identity),
                extra.item,
                extra.epoch,
            );
            let member = Member::open(
                link,
                GuardedDisk::<Here>::new(guarded, bin, self.config.kind),
                self.device_id(),
                self.config.kind,
                &store,
            )
            .map_err(|e| e.code().to_owned())?;
            Ok(Synced {
                path: path.clone(),
                member,
                store,
            })
        })();
        let extra = &mut self.extras[i];
        match opened {
            Ok(synced) => {
                extra.synced = Some(synced);
                extra.problem = None;
            }
            Err(code) => extra.problem = Some(code),
        }
    }

    /// One round of extra item `i`: its newest key, its member, and on the root its hub.
    async fn round_extra(&mut self, i: usize) -> Result<bool, RuntimeError> {
        let item = self.extras[i].item;
        if self.extras[i].epoch == 0 {
            // Its key had not reached this device: maybe now.
            let have = fetch_item_key(
                &self.control,
                &self.identity,
                &mut self.fleet,
                item,
                FIRST_EPOCH,
                TERM,
            )
            .await?;
            if !have {
                return Ok(false);
            }
            self.extras[i].epoch = FIRST_EPOCH;
            self.extras[i].problem = None;
        }
        if !self.is_root() {
            let epoch = newest_epoch(
                &self.control,
                &self.identity,
                &mut self.fleet,
                item,
                self.extras[i].epoch,
            )
            .await?;
            if epoch != self.extras[i].epoch {
                self.extras[i].epoch = epoch;
                if let Some(synced) = &mut self.extras[i].synced {
                    save_epoch(&mut synced.store, item, epoch)?;
                    synced.member.link_mut().set_epoch(epoch);
                }
            }
        }
        let mut busy = false;
        let clock = self.clock.clone();
        if let Some(synced) = &mut self.extras[i].synced {
            match synced
                .member
                .sync(&mut synced.store, &self.fleet, &*clock)
                .await
            {
                Ok(b) => busy |= b,
                // A network problem stops the round; anything else is this item's alone.
                Err(e) if e.class() == ErrorClass::Retryable => return Err(e),
                Err(e) => self.extras[i].problem = Some(e.code().to_owned()),
            }
        }
        if self.is_root() {
            self.refresh_extra_hub(i).await?;
            if let Some((hub, store, _)) = &mut self.extras[i].hub {
                busy |= hub.round(store, &self.fleet, &*clock).await?.events > 0;
            }
        }
        Ok(busy)
    }

    /// On the root, after the trust list changed: every epoch of the item wrapped to every
    /// active member, and the hub rebuilt with them.
    async fn refresh_extra_hub(&mut self, i: usize) -> Result<(), RuntimeError> {
        let version = self.fleet.trust().version();
        let item = self.extras[i].item;
        let epoch = self.extras[i].epoch;
        if self.extras[i]
            .hub
            .as_ref()
            .is_some_and(|(_, _, trust)| *trust == version)
        {
            return Ok(());
        }
        for (public, _) in self.active_members() {
            for e in FIRST_EPOCH..=epoch {
                if self.fleet.key(Scope::Item(item), e).is_some() {
                    publish_item_key(&self.control, &self.identity, &self.fleet, item, e, &public)
                        .await?;
                }
            }
        }
        // The previous hub's store is closed before the new hub opens one.
        let store = match self.extras[i].hub.take() {
            Some((_, store, _)) => store,
            None => Store::open(&store_dir(&self.config.state_dir, item, "hub")?)?,
        };
        let hub = self.hub_for(item, epoch, &store)?;
        self.extras[i].hub = Some((hub, store, version));
        Ok(())
    }

    /// On the root, at a revocation: every extra item's key moves to the next epoch, wrapped to
    /// itself first and then to the devices in `keep`; hubs are rebuilt at the next round.
    pub(super) async fn rotate_extra_keys(
        &mut self,
        keep: &[PublicIdentity],
    ) -> Result<(), RuntimeError> {
        let root = self.config.root.device_id();
        let me = self.identity.public();
        for i in 0..self.extras.len() {
            let item = self.extras[i].item;
            if self.extras[i].epoch == 0 {
                continue;
            }
            let current = newest_epoch(
                &self.control,
                &self.identity,
                &mut self.fleet,
                item,
                self.extras[i].epoch,
            )
            .await?;
            let next = current + 1;
            let key = EpochKey::generate(root, Scope::Item(item), next)?;
            self.fleet.add_key(Scope::Item(item), next, key);
            publish_item_key(&self.control, &self.identity, &self.fleet, item, next, &me).await?;
            self.extras[i].epoch = next;
            if let Some((_, store, trust)) = &mut self.extras[i].hub {
                save_epoch(store, item, next)?;
                // Rebuilt for the new list and epoch at the next round.
                *trust = 0;
            }
            if let Some(synced) = &mut self.extras[i].synced {
                save_epoch(&mut synced.store, item, next)?;
                synced.member.link_mut().set_epoch(next);
            }
            for public in keep {
                publish_item_key(
                    &self.control,
                    &self.identity,
                    &self.fleet,
                    item,
                    next,
                    public,
                )
                .await?;
            }
        }
        Ok(())
    }

    /// What the local UI shows of the extra items.
    pub fn extra_status(&self) -> Vec<ItemStatus> {
        self.extras
            .iter()
            .map(|e| {
                let mut findings: Vec<String> = e
                    .synced
                    .as_ref()
                    .map(|s| s.member.findings.iter().cloned().collect())
                    .unwrap_or_default();
                findings.extend(e.problem.clone());
                ItemStatus {
                    item: e.item,
                    path: e.synced.as_ref().map(|s| s.path.clone()),
                    pending: e.synced.as_ref().map_or(0, |s| s.member.pending()),
                    findings,
                }
            })
            .collect()
    }
}
