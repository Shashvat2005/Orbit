//! Bounded release latency observations for disposable local profiles.
use orbit_core::{Engine, ShareId};
use serde_json::json;
use std::{env, net::SocketAddr, path::Path, str::FromStr, time::Instant};

fn report(name: &str, samples: &[f64]) {
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    let p95 = sorted[((sorted.len() as f64 * 0.95).ceil() as usize).saturating_sub(1)];
    println!(
        "{name} ({}): median {:.3} ms, p95 {:.3} ms",
        sorted.len(),
        sorted[sorted.len() / 2],
        p95
    );
}

fn measure(
    mut op: impl FnMut() -> Result<(), Box<dyn std::error::Error>>,
    count: usize,
) -> Result<Vec<f64>, Box<dyn std::error::Error>> {
    (0..count)
        .map(|_| {
            let start = Instant::now();
            op()?;
            Ok(start.elapsed().as_secs_f64() * 1000.0)
        })
        .collect()
}

fn engine(home: &Path, profile: &str) -> Result<Engine, Box<dyn std::error::Error>> {
    Ok(Engine::open_profile(home, Some(profile), true)?)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.first().and_then(|v| v.to_str()) {
        Some("open") => {
            let home = args
                .get(1)
                .ok_or_else(|| std::io::Error::other("missing home"))?;
            let profile = args
                .get(2)
                .ok_or_else(|| std::io::Error::other("missing profile"))?
                .to_str()
                .ok_or_else(|| std::io::Error::other("invalid profile"))?;
            let _engine = engine(Path::new(home), profile)?;
        }
        Some("session") => {
            let home = Path::new(
                args.get(1)
                    .ok_or_else(|| std::io::Error::other("missing home"))?,
            );
            let profile = args
                .get(2)
                .ok_or_else(|| std::io::Error::other("missing local profile"))?
                .to_str()
                .ok_or_else(|| std::io::Error::other("invalid local profile"))?;
            let peer_profile = args
                .get(3)
                .ok_or_else(|| std::io::Error::other("missing peer profile"))?
                .to_str()
                .ok_or_else(|| std::io::Error::other("invalid peer profile"))?;
            let local = engine(home, profile)?;
            let peer = engine(home, peer_profile)?;
            let addr = SocketAddr::from_str(
                args.get(4)
                    .ok_or_else(|| std::io::Error::other("missing address"))?
                    .to_str()
                    .ok_or_else(|| std::io::Error::other("invalid address"))?,
            )?;
            let fp = args
                .get(5)
                .ok_or_else(|| std::io::Error::other("missing fingerprint"))?
                .to_str()
                .ok_or_else(|| std::io::Error::other("invalid fingerprint"))?;
            let share = ShareId::from_str(
                args.get(6)
                    .ok_or_else(|| std::io::Error::other("missing share id"))?
                    .to_str()
                    .ok_or_else(|| std::io::Error::other("invalid share id"))?,
            )?;
            report(
                "Engine::open_profile",
                &measure(
                    || {
                        let _ = engine(home, profile)?;
                        Ok(())
                    },
                    25,
                )?,
            );
            report(
                "device_info identity load",
                &measure(
                    || {
                        let _ = local.device_info()?;
                        Ok(())
                    },
                    25,
                )?,
            );

            let mut connects = Vec::with_capacity(25);
            for _ in 0..25 {
                let start = Instant::now();
                let remote = local.remote(fp, addr, false)?;
                connects.push(start.elapsed().as_secs_f64() * 1000.0);
                // The close request is outside the connection timing sample.
                remote.close()?;
            }
            report("TCP connect + TLS handshake + Orbit hello", &connects);

            let mut remote = local.remote(fp, addr, false)?;
            report(
                "persistent remote.ping round trip",
                &measure(
                    || {
                        let _ = remote.ping()?;
                        Ok(())
                    },
                    25,
                )?,
            );
            report(
                "persistent remote.stat round trip",
                &measure(
                    || {
                        let _ = remote.stat(share, "hello.txt".to_owned())?;
                        Ok(())
                    },
                    25,
                )?,
            );
            report(
                "server-local metadata lookup",
                &measure(
                    || {
                        let _ = peer.metadata(share, Path::new("hello.txt"))?;
                        Ok(())
                    },
                    25,
                )?,
            );
            report(
                "small JSON serialize + deserialize",
                &measure(
                    || {
                        let bytes =
                            serde_json::to_vec(&json!({"v":1,"seq":2,"body":{"op":"ping"}}))?;
                        let _: serde_json::Value = serde_json::from_slice(&bytes)?;
                        Ok(())
                    },
                    25,
                )?,
            );
            remote.close()?;
            println!(
                "Stat round trip includes client framing, loopback transport, server grant checks and metadata lookup, and response framing/transmission."
            );
        }
        _ => {
            return Err(std::io::Error::other(
                "usage: latency open HOME PROFILE | latency session HOME LOCAL_PROFILE PEER_PROFILE ADDR FINGERPRINT SHARE_ID",
            )
            .into());
        }
    }
    Ok(())
}
