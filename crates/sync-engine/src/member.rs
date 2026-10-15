//! Member side of ADR-003 §2-§3: reconcile one entry between the canonical state (layer a),
//! what this device last synced (layer b, [`Synced`]) and what the scanner sees on disk now.
//!
//! Pure: the runtime runs the steps through `platform-adapters` and `transfer`, and records
//! layer (b) with [`Synced::take_content`] / [`Synced::take_name`] only after a step succeeded.
//! The order between entries (parents first, a directory delete last) is the caller's.
use cpfs_index::{Content, EntryId, EntryKind, EntryState, Op, Proposal, Sha256, Status, Synced};
use cpfs_path_model::Name;

/// What the scanner sees now for an entry it already maps (by file identity, ADR-003 §10).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Observed {
    pub kind: EntryKind,
    pub parent: Option<EntryId>,
    pub name: Name,
    /// Files only.
    pub sha256: Option<Sha256>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Disk {
    /// The place could not be read: never a delete (I9).
    Unknown,
    Absent,
    Present(Observed),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ContentStep {
    None,
    /// A proposal for the entry is in flight (one per device and entry), or the disk is unknown.
    Wait,
    /// The user changed the content: upload it and propose an edit with these bases.
    ProposeEdit {
        sha256: Sha256,
        base_content: u64,
        base_exist: u64,
    },
    ProposeDelete {
        base_content: u64,
        base_exist: u64,
    },
    /// The canonical state is ahead and the disk still holds layer (b): place `content`,
    /// expecting `expect` at the entry's place (`None`: nothing there, place it at the canonical
    /// name and parent). ADR-003 §7.
    Fetch {
        content: Content,
        expect: Option<Sha256>,
    },
    /// Like `Fetch` with nothing expected, for a directory.
    MakeDir,
    /// Apply a delete: move the entry to the trash, expecting `expect` (ADR-003 §7-§8).
    Remove {
        expect: Option<Sha256>,
    },
    /// The disk already holds the canonical value: record it in layer (b), touch nothing.
    Adopt,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NameStep {
    None,
    Wait,
    /// The user renamed or moved the entry (spelling-exact: a case-only rename is a move).
    ProposeMove {
        parent: Option<EntryId>,
        name: Name,
        base_name: u64,
    },
    /// Move the entry on disk to the canonical name and parent.
    Relocate {
        parent: Option<EntryId>,
        name: Name,
    },
    Adopt,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Plan {
    pub content: ContentStep,
    pub name: NameStep,
}

const NOTHING: Plan = Plan {
    content: ContentStep::None,
    name: NameStep::None,
};

/// One entry, both attribute groups (ADR-003 §2 "Đối chiếu một entry"): a disk that differs from
/// layer (b) is proposed; a disk that matches layer (b) follows the canonical state when it is
/// ahead. A local change that already equals the canonical value is adopted, not proposed.
pub fn reconcile(
    canonical: Option<&EntryState>,
    synced: Option<&Synced>,
    disk: &Disk,
    in_flight: bool,
) -> Plan {
    let Some(synced) = synced else {
        return materialize(canonical, disk);
    };
    let observed = match disk {
        Disk::Unknown => {
            return Plan {
                content: ContentStep::Wait,
                name: NameStep::Wait,
            };
        }
        // Another kind at the same identity is a new item for the scanner, not this entry.
        Disk::Present(seen) if seen.kind == synced.kind => Some(seen),
        Disk::Present(_) | Disk::Absent => None,
    };
    let content = content_step(canonical, synced, observed, in_flight);
    let name = match (observed, &content) {
        (Some(_), _) if !synced.live => NameStep::None,
        // The entry is (re)placed or leaves the disk: its place follows from that step.
        (None, _)
        | (_, ContentStep::Remove { .. })
        | (_, ContentStep::MakeDir)
        | (_, ContentStep::ProposeDelete { .. })
        | (_, ContentStep::Fetch { expect: None, .. }) => NameStep::None,
        // One proposal in flight per device and entry: a rename waits for the edit's result.
        (Some(seen), ContentStep::ProposeEdit { .. }) => {
            match name_step(canonical, synced, seen, true) {
                NameStep::Wait => NameStep::Wait,
                _ => NameStep::None,
            }
        }
        (Some(seen), _) => name_step(canonical, synced, seen, in_flight),
    };
    Plan { content, name }
}

/// An entry this disk never had: create it at the canonical place once it is live.
fn materialize(canonical: Option<&EntryState>, disk: &Disk) -> Plan {
    let Some(state) = canonical.filter(|state| state.status == Status::Live) else {
        return NOTHING;
    };
    let content = match (disk, state.kind, state.content) {
        (Disk::Unknown, ..) => ContentStep::Wait,
        // The scanner reports Present only for entries it maps through layer (b).
        (Disk::Present(_), ..) => ContentStep::None,
        (Disk::Absent, EntryKind::Dir, _) => ContentStep::MakeDir,
        (Disk::Absent, EntryKind::File, Some(content)) => ContentStep::Fetch {
            content,
            expect: None,
        },
        (Disk::Absent, EntryKind::File, None) => ContentStep::None,
    };
    Plan {
        content,
        name: NameStep::None,
    }
}

fn content_step(
    canonical: Option<&EntryState>,
    synced: &Synced,
    observed: Option<&Observed>,
    in_flight: bool,
) -> ContentStep {
    let disk_sha = observed.and_then(|seen| seen.sha256);
    let changed =
        observed.is_some() != synced.live || observed.is_some() && disk_sha != synced.sha256;
    if changed {
        let equals_canonical = canonical.is_some_and(|state| {
            (state.status == Status::Live) == observed.is_some()
                && (observed.is_none() || state.content.map(|c| c.sha256) == disk_sha)
        });
        return match (in_flight, equals_canonical, observed, disk_sha) {
            (true, ..) => ContentStep::Wait,
            (false, true, ..) => ContentStep::Adopt,
            // Also a file back where a delete was synced: an edit after the delete (ADR-003 §5.1).
            (false, false, Some(_), Some(sha256)) => ContentStep::ProposeEdit {
                sha256,
                base_content: synced.content_seq,
                base_exist: synced.exist_seq,
            },
            // A directory back after its delete is a new item for the scanner.
            (false, false, Some(_), None) => ContentStep::None,
            (false, false, None, _) => ContentStep::ProposeDelete {
                base_content: synced.content_seq,
                base_exist: synced.exist_seq,
            },
        };
    }
    let Some(state) = canonical else {
        return ContentStep::None;
    };
    let ahead = state.ver_content.seq.get() > synced.content_seq
        || state.ver_exist.seq.get() > synced.exist_seq;
    if !ahead {
        return ContentStep::None;
    }
    let live = state.status == Status::Live;
    match (live, synced.live, state.kind, state.content) {
        (true, true, EntryKind::File, Some(content)) if Some(content.sha256) != synced.sha256 => {
            ContentStep::Fetch {
                content,
                expect: synced.sha256,
            }
        }
        (true, false, EntryKind::File, Some(content)) => ContentStep::Fetch {
            content,
            expect: None,
        },
        (true, false, EntryKind::Dir, _) => ContentStep::MakeDir,
        (false, true, ..) => ContentStep::Remove {
            expect: synced.sha256,
        },
        _ => ContentStep::Adopt,
    }
}

fn name_step(
    canonical: Option<&EntryState>,
    synced: &Synced,
    seen: &Observed,
    in_flight: bool,
) -> NameStep {
    if (seen.parent, &seen.name) != (synced.parent, &synced.name) {
        let equals_canonical =
            canonical.is_some_and(|state| (state.parent, &state.name) == (seen.parent, &seen.name));
        return if in_flight {
            NameStep::Wait
        } else if equals_canonical {
            NameStep::Adopt
        } else {
            NameStep::ProposeMove {
                parent: seen.parent,
                name: seen.name.clone(),
                base_name: synced.name_seq,
            }
        };
    }
    match canonical {
        Some(state) if state.ver_name.seq.get() > synced.name_seq => {
            if (state.parent, &state.name) == (synced.parent, &synced.name) {
                NameStep::Adopt
            } else {
                NameStep::Relocate {
                    parent: state.parent,
                    name: state.name.clone(),
                }
            }
        }
        _ => NameStep::None,
    }
}

/// Layer (b) after the hub accepted this device's own proposal (ADR-003 §2, fix #5): the
/// accepted `seq` with the values the device proposed, not whatever the disk holds now, so a
/// later local edit becomes a follow-up edit on that `seq` (I8). When the hub gave the entry
/// another name (`requested` is the name this device asked for), the disk still has the asked
/// name: layer (b) keeps it at the old base, so reconcile moves the file to the hub's name.
pub fn on_accept(
    synced: Option<&Synced>,
    proposal: &Proposal,
    state: &EntryState,
    requested: Option<&Name>,
) -> Synced {
    let mut next = match synced {
        Some(synced) => synced.clone(),
        None => Synced::of(state),
    };
    match &proposal.op {
        Op::Create { parent, .. } => {
            next = Synced::of(state);
            if let Some(name) = requested {
                next.parent = *parent;
                next.name = name.clone();
                next.name_seq = proposal.base_name;
            }
        }
        Op::Edit { .. } | Op::Delete | Op::Purge => next.take_content(state),
        Op::Move { parent, name } => {
            next.take_name(state);
            if (state.parent, &state.name) != (*parent, name) {
                next.parent = *parent;
                next.name = name.clone();
                next.name_seq = proposal.base_name;
            }
        }
    }
    next
}
