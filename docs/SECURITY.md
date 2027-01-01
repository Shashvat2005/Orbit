# Security and recovery

**Development profiles only.** Use generated data. There is no supported way to register a physical drive or an arbitrary path. On macOS the trusted home must be on the same filesystem as the system data directory. State and slot containers must be owned by the current user and private. Catalog files reject links. No listener starts implicitly. No login items, arbitrary deletion command or automatic source cleanup exist.

## Authority

- Device UUIDs are catalog labels. A portable marker contains version 1, a random volume UUID and registration time. Neither authenticates a peer. A valid marker arriving on a different simulated host requires explicit registration and a fresh grant. Unknown shares and write attempts against read-only grants fail.
- Only `slots/<slot>/files` can be granted. Marker and staging are siblings outside the granted tree. Each operation starts from an authorized handle, checks the attachment and root binding, then opens one component at a time with [no-follow flags](https://developer.apple.com/library/archive/documentation/System/Conceptual/ManPages_iPhoneOS/man2/open.2.html). Reject absolute paths, dot segments, empty components, backslashes, NUL, paths over 4096 bytes, components over 255 bytes and depth over 128. List symlink metadata without following it. Copies reject multiply linked files and special files.
- Display names may be lossy. Listing JSON includes original name bytes. Write bits describe metadata only. Keep CLI listings and IDs private. Errors avoid file paths, keys and SQL details.
- The sandbox assumes a trusted host, private home, OS and same-account processes. Device/inode checks help catch substitution. They cannot defend against a malicious local user with the same account, reused identities, same-device bind mounts, or every concurrent namespace or content change. Recheck grants before pages and publication. A page already in flight can finish. No Windows reparse-point containment is implemented. Do not expose the engine directly to untrusted requests.

## Network boundaries

- [Pairing](decisions/004-identity.md) requires a full independent certificate comparison. Labels are descriptive only. Do not publish cards, identifiers, endpoint histories or diagnostic output. The local control boundary trusts the current OS account. Explicit LAN operation is restricted to private IPv4. A private address alone does not imply a trustworthy network.
- Requests are capped at 8 KiB, responses at 512 KiB and remote pages at 128 entries. Sessions have a 10-second operation deadline, 256 request slots and a 120-second lifetime checked between requests. Eight simultaneous sockets per listener and one in-flight operation per stream limit work. Slow clients can still temporarily exhaust slots. Production rate limits, audit history and OS service isolation remain open.
- Only explicitly granted share IDs are visible. A writable grant cannot exceed the local grant. The one-shot download has a 64 MiB limit and discards its own failed scratch file. Jobs use 64 KiB frames inside bounded ranges and retain their private stages. Completed content is verified against the authenticated sender, which can still supply dishonest data.
- Revocation blocks new requests and invalidates existing sessions on their next request or chunk check. A response already being sent, queued bytes and copies already obtained cannot be recalled. Removing a share cascades all its peer grants. Loss of a transport never implies loss of trust.

## Remote transfer authority

- `shares add VOLUME --write` allows local writes. Remote control additionally requires `shares grant SHARE PEER --write` at the destination. Review historical v2 write grants before exposing a listener. The executing destination picks its own peer routes. Remote requests cannot set routes or inspect traffic counters.
- The TLS certificate and live pairing determine the caller. Remote list, history, items and commands are scoped to the original caller, epoch and valid destination authority. A different writer cannot take over. The local profile owner can inspect and cancel. Same-host jobs also require the initiator's source grant.
- For A requesting B to C, B checks both C's authenticated read grant and A's additional read grant. C supplies the actor from its accepted record. It cannot obtain a byte using A's grant alone. Revocation and pairing changes invalidate affected work. A restored grant can have a new generation. Start a new job when prior authority or source identity cannot be restored.
- The `small_files` extension uses the same pinned session. The provider bounds count, individual size and aggregate bytes before opening entries. It checks the connected peer and any additional controller for each member, and checks the grant again before sending. The owner checks frame lengths, entry order and the digest vector, then compares every synced stage to its own digest. A capability never conveys authority.
- The source rechecks grants for each frame. The owner checks before committing progress and before every rename. A group is visible one rename at a time. The last source checks run before the local publication transaction, so earlier members have a larger window for a concurrent change. No network operations run under the destination publication lock. Final source revalidation and destination publication happen on different hosts. A last-moment remote change cannot be made atomic with local rename. A compromised source could serve dishonest data. A permitted writer can use disk space and leave staged work. Review capacity and quotas before granting it.
- Timing, buffer, concurrency and fault-injection environment switches for the transfer labs require `--test-store`. Timings may contain job IDs and offsets. Keep raw traces local.
- Only generated local sandbox storage is supported. The private profile catalog contains relative names, peer routes, job history and digests. Protect the entire directory including temporary data and SQLite sidecars. There is no additional at-rest encryption.

## Catalog privacy

The local profile owner can read private historical evidence, including paths, controller fingerprints, old share IDs, full digests and device relationships that may outlive a grant. Protect the database, sidecars, backups, terminal output and JSON. They are sensitive local metadata. A local history command is an owner operation. Never forward its output as a peer response.

Catalog queries restrict publication rows to current local destination share and volume bindings. Scope predicates apply before aggregate counts. A digest, item UUID or path grants no access. Lookup of a selected file and explicit verification use the existing no-follow directory descriptors and single-link regular-file checks. The verifier reopens from a fresh authorized root after reading, then checks the latest publication and grant inside the writer. A removed grant cannot make a superseded publication current.

Remote controllers get only their own authorized job timeline, after checking the authenticated actor, pairing epoch, permissions and grant revisions. This response omits global event sequences, item IDs, filenames, content and location details. The protocol exposes no global history search, stats, verification or hash lookup. Destination publication failures retain a generic pending error. There is no automatic file discovery, catalog replication, telemetry, deletion or duplicate-based transfer bypass.

## Recovery

| Observation | Response |
| --- | --- |
| Missing or mismatched key | Check the profile and credential adapter. Never initialize over orphaned trust. Stop the listener first. An intentional `device reset --confirm` with the selected store replaces the local UUID and key and discards all peer trust, grants and invitations. Revoke the previous identity on other devices and pair afresh. |
| Missing mount | Keep the registration and grant offline. Restore the original simulated directory to a valid slot. |
| Duplicate or changed identity | Access fails closed. Isolate the clone. Investigate the original binding before explicitly registering again. |
| Marker missing, malformed, over 4 KiB or unknown version | No automatic repair. Preserve evidence. Recover a known-good marker or use a fresh slot. |
| Interruption around registration | SQLite rolls back unfinished writes. A fully written orphan marker can be registered again without `--sample`. Incomplete slots remain inaccessible. |
| Catalog failure | Stop writers. Preserve the database, WAL, shared-memory file and any rollback journal together. Do not reset, edit the schema version or silently replace the catalog. |
| One-shot copy conflict, cancellation or mismatch | No replacement. Only that operation's own unpublished scratch file is cleaned up. A crash can leave private staging data. |
| Durable job interruption | Restart the owner with its original profile. Inspect the job, item state, grants and volume before retrying. Published entries stay in place. Cancelled and orphaned private stages remain for review. |
| Exit 9 | A verified destination was published but directory sync failed. Inspect it before retrying. |

The [exclusive rename](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/sys/stdio.h) is local to one filesystem. Verification rereads through the OS cache. This does not prove power-loss durability. There is no move or automatic reclamation of job stages. See the [recovery model](TRANSFERS.md). Keychain and SQLite commits are separate. A failed initialization or reset can leave an unused credential. Old accounts are never silently overwritten or automatically deleted. Resolve unused items explicitly after confirming they are no longer needed. The test adapter stores 0600 plaintext in a private temporary profile. It never substitutes for Keychain. No hardware-bound key guarantee, cross-platform containment certification or real drive support exists.
