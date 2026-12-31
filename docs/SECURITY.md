# Security and recovery

**Local development only.** Use generated data. There is no supported way to register a physical drive or an arbitrary path. On macOS the trusted home must be on the same filesystem as the system data directory. State and slot containers must be owned by the current user and private. Catalog files reject links. No runtime listener, external credential, login item, deletion command or automatic source cleanup exists.

## Authority

- Device UUIDs are catalog labels. A portable marker contains version 1, a random volume UUID and registration time. Neither authenticates a peer. A valid marker arriving on a different simulated host requires explicit registration and a fresh grant. Unknown shares and write attempts against read-only grants fail.
- Only `slots/<slot>/files` can be granted. Marker and staging are siblings outside the granted tree. Each operation starts from an authorized handle, checks the attachment and root binding, then opens one component at a time with [no-follow flags](https://developer.apple.com/library/archive/documentation/System/Conceptual/ManPages_iPhoneOS/man2/open.2.html). Reject absolute paths, dot segments, empty components, backslashes, NUL, paths over 4096 bytes, components over 255 bytes and depth over 128. List symlink metadata without following it. Copies reject multiply linked files and special files.
- Display names may be lossy. Listing JSON includes original name bytes. Write bits describe metadata only. Keep CLI listings and IDs private. Errors avoid file paths, keys and SQL details.
- The sandbox assumes a trusted host, private home, OS and same-account processes. Device/inode checks help catch substitution. They cannot defend against a malicious local user with the same account, reused identities, same-device bind mounts, or every concurrent namespace or content change. Recheck grants before pages and publication. A page already in flight can finish. No Windows reparse-point containment is implemented. Do not expose the engine directly to untrusted requests.

## Recovery

| Observation | Response |
| --- | --- |
| Missing mount | Keep the registration and grant offline. Restore the original simulated directory to a valid slot. |
| Duplicate or changed identity | Access fails closed. Isolate the clone. Investigate the original binding before explicitly registering again. |
| Marker missing, malformed, over 4 KiB or unknown version | No automatic repair. Preserve evidence. Recover a known-good marker or use a fresh slot. |
| Interruption around registration | SQLite rolls back unfinished writes. A fully written orphan marker can be registered again without `--sample`. Incomplete slots remain inaccessible. |
| Catalog failure | Stop writers. Preserve the database and journal together. Do not reset, edit the schema version or silently replace the catalog. |
| Copy conflict, cancellation or mismatch | No replacement. Only the current operation's own unpublished scratch file is cleaned up. A hard crash can leave private staging data. Inspect before recovery. |
| Exit 9 | A verified destination was published but directory sync failed. Inspect it before retrying. |

The [exclusive rename](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/sys/stdio.h) is local to one filesystem. Verification rereads through the OS cache. This does not prove power-loss durability. There is no metadata-preserving move, persistent job queue, resume or automatic scratch reclamation. Future remote access requires authenticated devices, revocation, quotas, audit records, bounded requests and a platform-specific containment review.
