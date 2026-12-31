# Two disposable Orbit nodes on one Mac

Use a checkout with Python 3, Xcode command line tools and stable Rust. Run from the repository root.

```sh
source scripts/env.sh
cargo build --release --locked
```

Paste the following block as a unit into zsh or bash. It creates a **new temporary home** in a subshell. Only this generated lab is cleaned up. It binds ephemeral loopback ports, uses no Keychain items and requires no firewall change.

The two fingerprints below come directly from the respective local profiles. On separate devices obtain each full fingerprint from its own `device info` screen over an independently authenticated channel. Never take the expected fingerprint from an unverified invitation. Public cards travel over stdin and contain no private keys.

```sh
(
  set -eu
  umask 077
  lab=$(mktemp -d "${TMPDIR:-/tmp}/orbit-pair.XXXXXXXX")
  export HOME="$lab"
  bin="$PWD/target/release/orbit"
  left()  { "$bin" --json --test-store --profile left  "$@"; }
  right() { "$bin" --json --test-store --profile right "$@"; }
  field() { python3 -c 'import json,sys; print(json.load(sys.stdin)[sys.argv[1]])' "$1"; }
  cleanup() {
    left node stop >/dev/null 2>&1 || true
    right node stop >/dev/null 2>&1 || true
    wait || true
    case "$lab" in */orbit-pair.????????) rm -rf -- "$lab" ;; esac
  }
  trap cleanup EXIT

  left_fp=$(left device init | field fingerprint)
  right_fp=$(right device init | field fingerprint)
  left node start >"$lab/left.ready" &
  right node start >"$lab/right.ready" &
  for attempt in {1..100}; do
    if [ -s "$lab/left.ready" ] && [ -s "$lab/right.ready" ]; then break; fi
    sleep 0.05
  done
  addr=$(left node status | field address)
  right node status

  left pair invite >"$lab/offer"
  id=$(field id <"$lab/offer")
  right pair accept <"$lab/offer" >"$lab/reply"
  left pair approve "$id" "$right_fp" <"$lab/reply"
  right pair approve "$id" "$left_fp" --connect "$addr"
  left peers list

  volume=$(left sandbox register demo --sample | field id)
  share=$(left shares add "$volume" | field id)
  local_volume=$(right sandbox register inbox | field id)
  inbox=$(right shares add "$local_volume" --write | field id)
  right remote "$left_fp" "$addr" shares
  left shares grant "$share" "$right_fp"
  right remote "$left_fp" "$addr" browse "$share"
  right remote "$left_fp" "$addr" stat "$share" hello.txt
  right remote "$left_fp" "$addr" download "$share" hello.txt "$inbox" received.txt
  right stat "$inbox" received.txt

  left peers revoke "$right_fp"
  if right remote "$left_fp" "$addr" shares; then
    echo "Unexpected access after revocation" >&2
    exit 1
  fi
  left node stop
  right node stop
  wait
)
```

Expect an empty share list before granting access, a verified 14-byte receipt and a failed final connection. To preserve a lab during manual exploration, work inside a newly created temporary HOME and postpone cleanup until both nodes have stopped. Reuse the same profiles after a restart, checking the new address with `node status`. The port is independent of trust.

## Further commands

- `pair pending`, `pair cancel ID` or `pair reject ID` manage incomplete exchanges. If the connection breaks after the inviter approves, retry the final approval within the invitation lifetime. Cancel on both devices or allow the cards to expire.
- `device rename LABEL` changes a display label. `peers inspect FP`, `peers rename FP LABEL`, `peers remove FP` manage the local roster. A removed or revoked peer needs a new exchange and new grants.
- `shares permissions SHARE` and `shares ungrant SHARE FP` manage individual grants. `shares revoke SHARE` removes the whole local grant and every associated peer grant.
- `remote FP ADDR ping --watch` repeats a health check on Return over one connection. Idle timeouts still apply. Ctrl-C cancels a download or stops a foreground server.
- For a real private IPv4 test only, initialize a separate named profile with `device init --keychain` after authorizing a persistent credential. Omit `--test-store`. Run `node start --lan --bind PRIVATE_IP:0`, optionally adding `--advertise`. Use `node discover --interface LOCAL_PRIVATE_IP --seconds 3` for candidates. The joining approval needs `--connect IP:PORT --lan`. Subsequent client calls use `remote FP IP:PORT --lan shares`. Restart the listener after the bound interface address changes. Discovery can be left off entirely.
