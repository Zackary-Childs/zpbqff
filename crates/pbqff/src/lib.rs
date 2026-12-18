pub mod config;
pub mod coord_type;

#[cfg(test)]
mod tests;

use std::path::Path;

pub use intder::Intder;
use psqs::{
    geom::Geom,
    program::{Job, Program, ProgramError, ProgramResult, Template},
    queue::{Check, Queue},
};
pub use spectro::{Output, Spectro};

#[macro_export]
macro_rules! die {
    ($($t:tt)+) => {
        eprintln!($($t)+);
        std::process::exit(1);
    }
}

/// Report that some of the quantum chemistry jobs for `stage` failed and exit.
///
/// `resumable` should be true when a checkpoint was written (`check_int > 0`),
/// so the user is told they can pick up where the run stopped.
pub fn jobs_failed(stage: &str, nfailed: usize, resumable: bool) -> ! {
    let hint = if resumable {
        "A checkpoint was written, so once the problem is fixed you can \
         continue from where this run stopped with `pbqff -c`."
    } else {
        "Setting check_int in the input file writes checkpoints, which let \
         you continue a failed run with `pbqff -c` instead of starting over."
    };
    die!(
        "{stage} failed: {nfailed} job(s) either reported an error or never \
         produced output.\nLook at the job output (.out) files and the \
         scheduler's output (*.slurm.out / *.pbs.out) under opt/ and pts/ \
         for the reason.\n{hint}"
    );
}

/// Write `spectro`'s input file to `path` using `input_geom` (in bohr, in the
/// same frame as the force constants written next to it) instead of the
/// rotated, Ångström geometry Spectro keeps internally. Spectro reads its input
/// geometry as bohr and expects the force constants in the input frame, so
/// this is what makes `spectro spectro.in` reproduce the pbqff result.
pub fn write_spectro_input(
    spectro: &Spectro,
    input_geom: &symm::Molecule,
    path: impl AsRef<Path>,
) {
    let mut s = spectro.clone();
    s.geom = input_geom.clone();
    if let Err(e) = s.write(path.as_ref()) {
        log::warn!("failed to write {} with {e}", path.as_ref().display());
    }
}

/// clean up from a previous run, emitting warnings on failures
pub fn cleanup(dir: impl AsRef<Path>) {
    for d in ["opt", "pts", "freqs"] {
        let d = dir.as_ref().join(d);
        match std::fs::remove_dir_all(&d) {
            Ok(()) => {}
            // nothing to clean up on a fresh run
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => log::warn!("failed to remove '{d:?}' with {e}"),
        }
    }
}

pub fn make_check(check_int: usize, dir: impl AsRef<Path>) -> Check {
    if check_int == 0 {
        Check::None
    } else {
        Check::Some {
            check_int,
            check_dir: dir.as_ref().to_str().unwrap().to_owned(),
        }
    }
}

/// Optimize the geometry in `geom` using `template` and the provided `queue`.
/// Creates the `opt` directory if it doesn't already exist. For programs whose
/// optimization energy can't serve as the reference energy (see
/// [Program::opt_energy_is_reference]), the returned energy comes from a
/// single point at the optimized geometry instead.
///
/// With `continue_on_fail`, an optimization that ran out of steps without
/// converging is not an error if the program reports the last geometry it
/// reached ([Program::failed_opt_geom]): the result is that geometry, with
/// the energy of a single point there. The returned flag says whether the
/// optimization converged.
pub fn optimize(
    dir: impl AsRef<Path>,
    program: &dyn Program,
    queue: &dyn Queue,
    geom: Geom,
    template: Template,
    charge: isize,
    continue_on_fail: bool,
) -> Result<(ProgramResult, bool), ProgramError> {
    let opt_dir = dir.as_ref().join("opt");
    let _ = std::fs::create_dir(&opt_dir);
    let opt_file = opt_dir.join("opt").to_str().unwrap().to_owned();
    let opt = Job::new(opt_file.clone(), template.clone(), charge, geom, 0);
    let mut res = vec![Default::default(); 1];
    let mut converged = true;
    match queue.energize(
        program,
        opt_dir.to_str().unwrap(),
        vec![opt],
        &mut res,
    ) {
        Ok(time) => eprintln!("total optimize time: {time:.1} sec"),
        Err(e) => {
            let last = continue_on_fail
                .then(|| program.failed_opt_geom(&opt_file))
                .flatten();
            let Some(atoms) = last else {
                return Err(ProgramError::ErrorInOutput(format!(
                    "{} jobs failed",
                    e.len()
                )));
            };
            log::warn!(
                "the geometry optimization did not converge; continuing from \
                 the last geometry it reached (geom_opt_fail_continue)"
            );
            eprintln!(
                "the geometry optimization did not converge; continuing from \
                 the last geometry it reached (geom_opt_fail_continue)"
            );
            res[0] = ProgramResult {
                energy: f64::NAN,
                cart_geom: Some(atoms),
                time: 0.0,
            };
            converged = false;
        }
    }
    let mut res = res.pop().unwrap();
    if converged && program.opt_energy_is_reference() {
        return Ok((res, converged));
    }
    let Some(cart) = res.cart_geom.clone() else {
        return Ok((res, converged));
    };
    let ref_file = opt_dir.join("ref").to_str().unwrap().to_owned();
    let job = Job::new(ref_file, template, charge, Geom::Xyz(cart), 0);
    let mut energy = vec![0.0; 1];
    let time = queue
        .drain(
            program,
            opt_dir.to_str().unwrap(),
            vec![job],
            &mut energy,
            Check::None,
        )
        .map_err(|e| {
            ProgramError::ErrorInOutput(format!(
                "reference single point failed ({} jobs)",
                e.len()
            ))
        })?;
    if converged {
        eprintln!(
            "total ref time: {time:.1} sec\n\
             reference energy {:.12} from a single point at the optimized \
             geometry (the optimization reported {:.12})",
            energy[0], res.energy
        );
    } else {
        eprintln!(
            "total ref time: {time:.1} sec\n\
             reference energy {:.12} from a single point at the last \
             geometry of the optimization",
            energy[0]
        );
    }
    res.energy = energy[0];
    Ok((res, converged))
}

/// Like [optimize] but runs a single-point energy instead of an optimization.
/// Also creates the `opt` directory, if it doesn't already exist.
pub fn ref_energy(
    program: &dyn Program,
    queue: &dyn Queue,
    geom: Geom,
    template: Template,
    charge: isize,
) -> f64 {
    ref_energy_named("ref", program, queue, geom, template, charge)
}

/// Like [ref_energy] but the job is written as `opt/{name}`, so it cannot be
/// confused with another reference job in the same `opt` directory
pub fn ref_energy_named(
    name: &str,
    program: &dyn Program,
    queue: &dyn Queue,
    geom: Geom,
    template: Template,
    charge: isize,
) -> f64 {
    let _ = std::fs::create_dir("opt");
    let opt = Job::new(format!("opt/{name}"), template, charge, geom, 0);
    let mut res = vec![0.0; 1];
    let time = queue
        .drain(program, "opt", vec![opt], &mut res, Check::None)
        .unwrap_or_else(|e| jobs_failed("reference energy", e.len(), false));
    eprintln!("total ref time: {time:.1} sec");
    res.pop().unwrap()
}

// TODO I might have a QFF trait in this package that I can implement on
// psqs::Programs to extend them; pass the common stuff into run and then make
// run a method on this trait
