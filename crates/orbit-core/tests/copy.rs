#![cfg(any(target_os = "macos", target_os = "linux"))]
mod common;
use common::Lab;
use orbit_core::{Access, CopyPhase, Engine, Error};
use std::{
    fs,
    ops::ControlFlow::{Break, Continue},
    os::unix::fs::symlink,
    path::Path,
};

type Test = Result<(), Box<dyn std::error::Error>>;

#[test]
fn streaming_across_shares_and_empty_file() -> Test {
    let mut lab = Lab::new(Access::ReadOnly);
    let other = lab.engine.register("beta", false)?;
    let dest = lab.engine.grant(other.id, Access::ReadWrite)?;
    let output = lab.home.path().join(".orbit-dev/slots/beta/files/target");
    let data = vec![75; 1_048_599];
    fs::write(lab.files.join("source"), &data)?;
    let mut phases = [0, 0];
    let receipt = lab.engine.copy(
        lab.share,
        Path::new("source"),
        dest.id,
        Path::new("target"),
        |p| {
            assert!(!output.exists());
            assert!(p.bytes <= p.total);
            phases[usize::from(p.phase == CopyPhase::Verifying)] += 1;
            Continue(())
        },
    )?;
    assert!(phases.iter().all(|&n| n >= 5));
    assert_eq!(receipt.blake3, blake3::hash(&data).to_hex().as_str());
    assert_eq!(fs::read(output)?, data);
    assert_eq!(fs::read(lab.files.join("source"))?, data);
    assert_eq!(lab.engine.volumes()?.len(), 2);
    lab.engine.unregister(lab.volume)?;
    fs::write(
        lab.home.path().join(".orbit-dev/slots/beta/files/empty"),
        b"",
    )?;
    assert_eq!(
        lab.engine
            .copy(
                dest.id,
                Path::new("empty"),
                dest.id,
                Path::new("out"),
                |_| Continue(())
            )?
            .bytes,
        0
    );
    Ok(())
}

#[test]
fn no_overwrite_before_or_during_copy() -> Test {
    let lab = Lab::new(Access::ReadWrite);
    fs::write(lab.files.join("source"), b"safe")?;
    for _ in 0..2 {
        let result = lab.engine.copy(
            lab.share,
            Path::new("source"),
            lab.share,
            Path::new("winner"),
            |p| {
                if p.phase == CopyPhase::Verifying && p.bytes == 0 {
                    fs::write(lab.files.join("winner"), b"first").expect("race");
                }
                Continue(())
            },
        );
        assert!(matches!(result, Err(Error::Conflict)));
        assert_eq!(fs::read(lab.files.join("winner"))?, b"first");
    }
    assert_eq!(fs::read(lab.files.join("source"))?, b"safe");
    Ok(())
}

#[test]
fn cancellation_in_either_phase_cleans_only_owned_scratch() -> Test {
    let lab = Lab::new(Access::ReadWrite);
    let stage = lab.home.path().join(".orbit-dev/staging");
    fs::write(stage.join("keep.part"), b"other job")?;
    fs::write(lab.files.join("in"), vec![11; 524_288])?;
    for phase in [CopyPhase::Copying, CopyPhase::Verifying] {
        let result = lab.engine.copy(
            lab.share,
            Path::new("in"),
            lab.share,
            Path::new("out"),
            |p| {
                if p.phase == phase && p.bytes > 0 {
                    Break(())
                } else {
                    Continue(())
                }
            },
        );
        assert!(matches!(result, Err(Error::Cancelled)));
        assert!(!lab.files.join("out").exists());
        assert_eq!(fs::read_dir(&stage)?.count(), 1);
        assert_eq!(fs::read(stage.join("keep.part"))?, b"other job");
        assert_eq!(fs::read(lab.files.join("in"))?, vec![11; 524_288]);
    }
    Ok(())
}

#[test]
fn detects_mutation_and_rechecks_authority_at_publication() -> Test {
    for fault in 0..4 {
        let lab = Lab::new(Access::ReadWrite);
        fs::write(lab.files.join("in"), b"original")?;
        let mut control = Engine::open(lab.home.path())?;
        let result = lab.engine.copy(
            lab.share,
            Path::new("in"),
            lab.share,
            Path::new("out"),
            |p| {
                if p.phase == CopyPhase::Verifying && p.bytes == 0 {
                    match fault {
                        0 => fs::write(lab.files.join("in"), b"mutated input").expect("modify"),
                        1 => {
                            let temp = fs::read_dir(lab.home.path().join(".orbit-dev/staging"))
                                .expect("stage")
                                .next()
                                .expect("file")
                                .expect("entry")
                                .path();
                            fs::write(temp, b"tampered").expect("modify");
                        }
                        2 => control.revoke(lab.share).expect("revoke"),
                        _ => fs::rename(
                            lab.files.parent().expect("slot"),
                            lab.home.path().join("unplugged"),
                        )
                        .expect("remove"),
                    }
                }
                Continue(())
            },
        );
        assert!(matches!(
            (fault, result),
            (0, Err(Error::Changed))
                | (1, Err(Error::Verification))
                | (2, Err(Error::Denied))
                | (3, Err(Error::Unavailable))
        ));
        assert!(!lab.files.join("out").exists());
        assert!(!lab.home.path().join("unplugged/files/out").exists());
    }
    Ok(())
}

#[test]
fn links_and_read_only_destinations_are_never_used() -> Test {
    let lab = Lab::new(Access::ReadOnly);
    fs::write(lab.files.join("in"), b"x")?;
    assert!(matches!(
        lab.engine.copy(
            lab.share,
            Path::new("in"),
            lab.share,
            Path::new("out"),
            |_| Continue(())
        ),
        Err(Error::Denied)
    ));
    let lab = Lab::new(Access::ReadWrite);
    let outside = lab.home.path().join("private");
    fs::write(&outside, b"outside")?;
    fs::hard_link(&outside, lab.files.join("hard"))?;
    symlink(&outside, lab.files.join("link"))?;
    symlink(lab.home.path(), lab.files.join("escape"))?;
    fs::write(lab.files.join("in"), b"inside")?;
    for (src, dst) in [
        ("link", "out"),
        ("hard", "out"),
        ("in", "escape/out"),
        ("in", "link"),
        ("../.orbit/volume.json", "out"),
    ] {
        assert!(
            lab.engine
                .copy(lab.share, Path::new(src), lab.share, Path::new(dst), |_| {
                    Continue(())
                })
                .is_err()
        );
    }
    assert_eq!(fs::read(outside)?, b"outside");
    assert!(!lab.home.path().join("out").exists());
    Ok(())
}
