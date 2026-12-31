# ADR 002 · Connectivity

**Proposed, pending Phase 2 validation.** Keep storage transport-independent. Prefer same-machine execution, then authenticated direct LAN, direct internet and finally encrypted relay. Separate bounded control messages for presence, grants, metadata, job IDs and progress from backpressured data streams for chunks, checkpoints and verification. Never route a host-to-host file through its controller.

## Evidence and options

- [iroh](https://docs.rs/iroh/latest/iroh/) documents authenticated, encrypted QUIC, public-key addressing, hole punching and relay fallback. A relay may bootstrap a connection before a direct path wins. Known reachable addresses allow direct operation. Its [MIT/Apache-2.0 repository](https://github.com/n0-computer/iroh) includes the self-hostable relay. Prefer a prototype over building traversal. Recheck the [release history](https://github.com/n0-computer/iroh/releases) and pin the precise API before adopting.
- [Quinn](https://github.com/quinn-rs/quinn) provides Rust QUIC under MIT/Apache-2.0. It is a fallback for direct LAN experiments. Orbit would still need a maintained solution for internet traversal, rendezvous and relay.
- [Tailscale](https://tailscale.com/docs/reference/connection-types) can supply an optional test overlay with direct and relayed paths. The [client repository](https://github.com/tailscale/tailscale) uses BSD-3-Clause. Hosted coordination, account and [plan terms](https://tailscale.com/pricing) are separate. Avoid requiring a second product for offline LAN use.
- [Multicast DNS](https://www.rfc-editor.org/rfc/rfc6762.html) can advertise local candidates without internet. Test native DNS-SD versus [iroh's mDNS variant](https://docs.rs/iroh-mdns-address-lookup/latest/iroh_mdns_address_lookup/). Explicitly filter published addresses. Discovery leaks presence and may fail across VLANs. Offer manual exchange of a verified peer address. Discovery confers no trust.

## Operational policy

Disable networking by default. For offline mode explicitly restrict bind addresses, remove public discovery and relay transports, and verify absence of external traffic. The [iroh builder](https://docs.rs/iroh/latest/iroh/endpoint/struct.Builder.html) has configurable defaults, including public relays. Merely supplying a local address is insufficient evidence of isolation. When rendezvous fails, try verified direct candidates. If all routes fail, pause with an offline state and retry with bounded backoff. Never downgrade authentication.

An explicit pairing ceremony must bind a device record to an OS-protected peer key. Check the key, revocation, share and requested operation on every new request. Use bounded frames, stable request IDs, replay protection and deduplication before admitting mutations. Authentication alone grants no files.

[iroh bindings](https://github.com/n0-computer/iroh-ffi/blob/main/README.md) cover Swift and Kotlin for the stabilized endpoint API. Validate Flutter integration, suspension, battery, roaming and [Apple](https://developer.apple.com/documentation/technotes/tn3179-understanding-local-network-privacy) and [Android](https://developer.android.com/privacy-and-security/local-network-permission) LAN permissions on devices. Mobile clients never provide storage.

LAN requires no hosted service budget. On 2027-01-01 [iroh pricing](https://www.iroh.computer/pricing) listed a free rate-limited public tier without uptime guarantees and Pro at USD 19/month with 100 GB egress plus possible usage fees. A fully relayed 500 GB job exceeds that allowance. Compare hosted plans against regional compute, bandwidth, monitoring and operations for self-hosting. Reprice before shipping.

**Measured scope.** Two isolated Rust engines exchanged a ping, capabilities and a fixed read-only listing via loopback TCP using [rustls mutual TLS](https://docs.rs/rustls/latest/rustls/server/struct.WebPkiClientVerifier.html) with fresh in-memory credentials. An untrusted client was rejected. No iroh, QUIC, NAT, discovery, relay, phone or WAN path has been validated.
