// SPDX-License-Identifier: AGPL-3.0-only
//! Adversarial transfer regressions against temporary files and simulated
//! devices. Each case file ports one group of Python tests and names them;
//! the shared doubles are in `transfer_support/`.
//!
//! | Case file | What it covers |
//! |---|---|
//! | `operations` | Copy, move and delete on local files |
//! | `endless` | Files on a share that never end |
//! | `containment` | Refusing to place a folder inside itself |
//! | `conflicts` | Skip, Keep both and moves into the item's own folder |
//! | `replace` | Replace: overwriting files and merging folders |
//! | `cross_moves` | Moves finished by a staged copy and removing what was copied |
//! | `failures` | Failures injected at every step of a copy or replacement |
//! | `elevation` | Continue writes into a denied destination as administrator |
//! | `error_names` | Failed copies name the real item, not the staging |
//! | `snapshots` | Previous-version (snapshot) protection |
//! | `modes` | Unix modes on backends without `chmod` |
//! | `devices` | Uploads to phones and moves on them |
//! | `same_device` | Copies within one phone |
//! | `device_replace` | Replace and publication races on phones |
//! | `device_cleanup` | Cleanup and verification after failed uploads |
//! | `mtp_adapter` | The production GIO adapter on a simulated phone |
//! | `gio_integration` | The engine over the production GIO adapter |
//! | `gio_engine` | File names that are not valid UTF-8 through GIO |
//! | `staging_cleanup` | Local staging cleanup through GIO |
//! | `holes` | Files with holes, whose copies keep them |
//! | `limits` | Free space, file size, names and links the destination cannot hold |
//! | `linked_folders` | Folders on a share that are links on the server |
//! | `copy_resume` | Resuming a copy the app never finished from its transfer journal |
//! | `copy_verify` | Verified and speed-limited copies, with faults injected into what they write |
//! | `parallel` | A folder's small files copied several at a time, the same as one at a time |

mod transfer_support;

#[path = "transfer_cases/conflicts.rs"]
mod conflicts;
#[path = "transfer_cases/containment.rs"]
mod containment;
#[path = "transfer_cases/copy_resume.rs"]
mod copy_resume;
#[path = "transfer_cases/copy_verify.rs"]
mod copy_verify;
#[path = "transfer_cases/cross_moves.rs"]
mod cross_moves;
#[path = "transfer_cases/device_cleanup.rs"]
mod device_cleanup;
#[path = "transfer_cases/device_replace.rs"]
mod device_replace;
#[path = "transfer_cases/devices.rs"]
mod devices;
#[path = "transfer_cases/elevation.rs"]
mod elevation;
#[path = "transfer_cases/endless.rs"]
mod endless;
#[path = "transfer_cases/error_names.rs"]
mod error_names;
#[path = "transfer_cases/failures.rs"]
mod failures;
#[path = "transfer_cases/gio_engine.rs"]
mod gio_engine;
#[path = "transfer_cases/gio_integration.rs"]
mod gio_integration;
#[path = "transfer_cases/holes.rs"]
mod holes;
#[path = "transfer_cases/limits.rs"]
mod limits;
#[path = "transfer_cases/linked_folders.rs"]
mod linked_folders;
#[path = "transfer_cases/modes.rs"]
mod modes;
#[path = "transfer_cases/mtp_adapter.rs"]
mod mtp_adapter;
#[path = "transfer_cases/operations.rs"]
mod operations;
#[path = "transfer_cases/parallel.rs"]
mod parallel;
#[path = "transfer_cases/replace.rs"]
mod replace;
#[path = "transfer_cases/replace_on_server.rs"]
mod replace_on_server;
#[path = "transfer_cases/same_device.rs"]
mod same_device;
#[path = "transfer_cases/skipped_moves.rs"]
mod skipped_moves;
#[path = "transfer_cases/snapshots.rs"]
mod snapshots;
#[path = "transfer_cases/staging_cleanup.rs"]
mod staging_cleanup;
