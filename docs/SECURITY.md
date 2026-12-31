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
- Only explicitly granted share IDs are visible. A writable grant cannot exceed the local grant. There are no remote writes. Files stream in frames up to 64 KiB with a 64 MiB file limit. Ctrl-C cancels before publication. On connection failure the client discards its own incomplete staging file. Completed content is verified against the authenticated sender, which can still supply dishonest data.
- Revocation blocks new requests and invalidates existing sessions on their next request or chunk check. A response already being sent, queued bytes and copies already obtained cannot be recalled. Removing a share cascades all its peer grants. Loss of a transport never implies loss of trust.

## Recovery

| Observation | Response |
| --- | --- |
| Missing or mismatched key | Check the profile and credential adapter. Never initialize over orphaned trust. Stop the listener first. An intentional `device reset --confirm` with the selected store replaces the local UUID and key and discards all peer trust, grants and invitations. Revoke the previous identity on other devices and pair afresh. |
| Missing mount | Keep the registration and grant offline. Restore the original simulated directory to a valid slot. |
| Duplicate or changed identity | Access fails closed. Isolate the clone. Investigate the original binding before explicitly registering again. |
| Marker missing, malformed, over 4 KiB or unknown version | No automatic repair. Preserve evidence. Recover a known-good marker or use a fresh slot. |
| Interruption around registration | SQLite rolls back unfinished writes. A fully written orphan marker can be registered again without `--sample`. Incomplete slots remain inaccessible. |
| Catalog failure | Stop writers. Preserve the database and journal together. Do not reset, edit the schema version or silently replace the catalog. |
| Copy conflict, cancellation or mismatch | No replacement. Only the current operation's own unpublished scratch file is cleaned up. A hard crash can leave private staging data. Inspect before recovery. |
| Exit 9 | A verified destination was published but directory sync failed. Inspect it before retrying. |

The [exclusive rename](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/sys/stdio.h) is local to one filesystem. Verification rereads through the OS cache. This does not prove power-loss durability. There is no metadata-preserving move, persistent job queue, resume or automatic scratch reclamation. Keychain and SQLite commits are separate. A failed initialization or reset can leave an unused credential. Old accounts are never silently overwritten or automatically deleted. Resolve unused items explicitly after confirming they are no longer needed. The test adapter stores 0600 plaintext in a private temporary profile. It never substitutes for Keychain. No hardware-bound key guarantee, cross-platform containment certification or real drive support exists.
