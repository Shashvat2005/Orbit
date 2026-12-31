//! Local diagnostic measurements, not a statistically controlled device benchmark.
use orbit_core::{Access, Engine};
use std::{
    fs::File,
    hint::black_box,
    io::Write,
    ops::ControlFlow,
    path::Path,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn median(n: usize, mut op: impl FnMut() -> Result<()>) -> Result<Duration> {
    let mut samples = Vec::with_capacity(n);
    for _ in 0..n {
        let start = Instant::now();
        op()?;
        samples.push(start.elapsed());
    }
    samples.sort_unstable();
    Ok(samples[n / 2])
}

fn main() -> Result<()> {
    let sizes: &[usize] = match std::env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [] => &[1_000, 10_000],
        [flag] if flag == "--large" => &[1_000, 10_000, 100_000],
        _ => return Err("expected zero arguments or --large".into()),
    };
    let tmp = tempfile::tempdir()?;
    let space = rustix::fs::fstatvfs(File::open(tmp.path())?)?;
    let free = space.f_bavail.saturating_mul(space.f_frsize);
    if free < if sizes.len() > 2 { 4 << 30 } else { 1 << 30 } {
        return Err("insufficient free space for generated benchmark".into());
    }
    let mut engine = Engine::open(tmp.path())?;
    let volume = engine.register("bench", false)?;
    let share = engine.grant(volume.id, Access::ReadWrite)?.id;
    let root = tmp.path().join(".orbit-dev/slots/bench/files");
    let startup = median(31, || {
        black_box(Engine::open(tmp.path())?.device_id()?);
        Ok(())
    })?;
    println!("warm catalog open + identity + close {startup:?}");
    for &size in sizes {
        let name = size.to_string();
        let subdir = root.join(&name);
        std::fs::create_dir(&subdir)?;
        for i in 0..size {
            File::create_new(subdir.join(i.to_string()))?;
        }
        let first = median(11, || {
            let page = engine.browse(share, Path::new(&name), 0, 100)?;
            assert_eq!(page.entries.len(), 100);
            black_box(page);
            Ok(())
        })?;
        let full = median(5, || {
            let mut cursor = engine.directory(share, Path::new(&name))?;
            let mut n = 0;
            loop {
                let page = cursor.page(256)?;
                n += page.entries.len();
                if page.next_offset.is_none() {
                    break;
                }
            }
            assert_eq!(n, size);
            Ok(())
        })?;
        println!("{size} entries · first 100 {first:?} · full listing {full:?}");
    }
    let stat = median(101, || {
        black_box(engine.metadata(share, Path::new("1000/0"))?);
        Ok(())
    })?;
    println!("single authorized metadata lookup {stat:?}");
    const MIB: usize = 16;
    let mut input = File::create_new(root.join("input"))?;
    let block = vec![0x65; 256 * 1024];
    for _ in 0..MIB * 4 {
        input.write_all(&block)?;
    }
    input.sync_all()?;
    drop(input);
    let hash = median(5, || {
        let mut hasher = blake3::Hasher::new();
        hasher.update_reader(File::open(root.join("input"))?)?;
        black_box(hasher.finalize());
        Ok(())
    })?;
    let mut run = 0;
    let copy = median(3, || {
        run += 1;
        let receipt = engine.copy(
            share,
            Path::new("input"),
            share,
            Path::new(&format!("copy-{run}")),
            |_| ControlFlow::Continue(()),
        )?;
        assert_eq!(receipt.bytes, MIB as u64 * 1024 * 1024);
        Ok(())
    })?;
    println!(
        "{MIB} MiB · BLAKE3 read {:.1} MiB/s · verified copy {:.1} MiB/s",
        MIB as f64 / hash.as_secs_f64(),
        MIB as f64 / copy.as_secs_f64()
    );
    Ok(())
}
