use std::{
    fs::{File, read_to_string},
    io::Write,
};

use symm::Atom;

use crate::geom::Geom;

use super::{Job, Procedure, Program, ProgramError, ProgramResult};

#[cfg(test)]
mod tests;

/// Psi4 input and output support. With `gpu`, every calculation runs on the
/// GPU through cuEST.
#[derive(Debug, Clone, Copy, Default)]
pub struct Psi4 {
    pub gpu: bool,
}

/// Every geometry is moved by this much (in Å, the same as 0.31, 0.47 and
/// 0.73 bohr) before it goes into an input file, and moved back when an
/// optimized geometry is read. Psi4 looks for symmetry about the origin
/// whenever the geometry changes, even with `symmetry c1`, and stops with
/// "Unrecognized point group bits" when a nearly symmetric geometry passes
/// only some of its tests. Away from the origin it never finds any symmetry.
/// Moving every atom by the same amount does not change the energy.
pub const SHIFT: [f64; 3] = [0.164045, 0.248713, 0.386299];

/// Lines written before the template with `gpu`: cuEST on, and its mixed
/// precision off, since a QFF needs every energy to full double precision.
/// A `cuest_mixed_precision` in the template comes later and wins.
const GPU_HEADER: &str = "# from pbqff (gpu = true)
set use_cuest true
set cuest_mixed_precision false

";

/// Lines written before the template of an optimization: `{{.procedure}}`
/// becomes `pbqff_optimize`, which marks an optimization that ran out of
/// steps instead of stopping, so that the lines after the template still
/// print the last geometry it reached (see [Psi4::failed_opt_geom]). Any other
/// error stops Psi4 as usual.
const OPT_HEADER: &str = r#"# from pbqff: report an optimization that does not converge
def pbqff_optimize(*args, **kwargs):
    try:
        return optimize(*args, **kwargs)
    except Exception as err:
        if type(err).__name__ != "OptimizationConvergenceError":
            raise
        psi4.core.print_out("\nPBQFF OPTIMIZATION FAILED {}\n".format(" ".join(str(err).split())))

"#;

/// Lines written after the template: the energy of the last calculation and
/// the geometry it was computed at, in a form [Psi4::read_output] can find.
const FOOTER: &str = r#"
# from pbqff: the energy and the geometry it belongs to
pbqff_mol = psi4.core.get_active_molecule()
pbqff_xyz = pbqff_mol.geometry().np * psi4.constants.bohr2angstroms
psi4.core.print_out("\nPBQFF ENERGY {:.15f}\n".format(psi4.variable("CURRENT ENERGY")))
for pbqff_i in range(pbqff_mol.natom()):
    psi4.core.print_out("PBQFF ATOM {} {:.12f} {:.12f} {:.12f}\n".format(pbqff_mol.symbol(pbqff_i), *pbqff_xyz[pbqff_i]))
"#;

impl Program for Psi4 {
    fn command(&self, filename: &str) -> String {
        format!("$PSI4_CMD {filename}.in {filename}.out")
    }

    fn infile(&self, job: &Job) -> String {
        job.filename.clone() + ".in"
    }

    fn extension(&self) -> &'static str {
        "in"
    }

    /// Write a Psi4 input file from the template, which must contain
    /// `{{.geom}}` inside its molecule block and `{{.procedure}}` where the
    /// calculation goes, and may contain `{{.charge}}`. For example:
    ///
    /// ```text
    /// memory 4 gb
    /// molecule {
    /// {{.charge}} {{.mult}}
    /// {{.geom}}
    /// }
    /// set {
    ///     basis cc-pvdz
    ///     e_convergence 10
    ///     d_convergence 10
    /// }
    /// {{.procedure}}('b3lyp')
    /// ```
    ///
    /// `{{.procedure}}` becomes `energy`, `optimize` (through
    /// `pbqff_optimize`, see [OPT_HEADER]) or `frequency`.
    /// `{{.geom}}` becomes the Cartesian coordinates in Å, moved by [SHIFT],
    /// after the lines `units angstrom`, `no_com`, `no_reorient` and
    /// `symmetry c1`, so that Psi4 neither moves nor turns the molecule and
    /// every point is computed the same way. (`{{.mult}}` is filled in when
    /// pbqff reads its input file.)
    fn write_input(&self, job: &Job, proc: Procedure) {
        let Geom::Xyz(atoms) = &job.geom else {
            panic!("pbqff passes Psi4 Cartesian coordinates only")
        };
        let mut geom =
            String::from("units angstrom\nno_com\nno_reorient\nsymmetry c1\n");
        for a in atoms {
            geom.push_str(&format!(
                "{} {:.12} {:.12} {:.12}\n",
                a.label(),
                a.x + SHIFT[0],
                a.y + SHIFT[1],
                a.z + SHIFT[2],
            ));
        }
        let procedure = match proc {
            Procedure::Opt => "pbqff_optimize",
            Procedure::Freq => "frequency",
            Procedure::SinglePt => "energy",
        };
        let mut body = job
            .template
            .header
            .replace("{{.procedure}}", procedure)
            .replace("{{.charge}}", &job.charge.to_string())
            .replace("{{.geom}}\n", &geom)
            .replace("{{.geom}}", &geom);
        if !body.ends_with('\n') {
            body.push('\n');
        }
        let gpu = if self.gpu { GPU_HEADER } else { "" };
        let opt = if proc == Procedure::Opt {
            OPT_HEADER
        } else {
            ""
        };
        let header = format!("{gpu}{opt}");

        let filename = self.infile(job);
        let mut file = File::create(&filename)
            .unwrap_or_else(|e| panic!("failed to create {filename} with {e}"));
        write!(file, "{header}{body}{FOOTER}")
            .expect("failed to write Psi4 input file");
    }

    /// Read the energy (and for an optimization the geometry) printed by the
    /// lines [Psi4::write_input] adds to every input.
    fn read_output(
        &self,
        filename: &str,
    ) -> Result<ProgramResult, ProgramError> {
        let outfile = format!("{filename}.out");
        let contents = match read_to_string(&outfile) {
            Ok(contents) => contents,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(ProgramError::FileNotFound(outfile));
            }
            Err(e) => {
                return Err(ProgramError::ReadFileError(outfile, e.kind()));
            }
        };
        parse_output(&contents, &outfile)
    }

    /// The energy at the end of an optimization belongs to the last
    /// gradient Psi4 computed, which need not be exactly the geometry the
    /// optimization ends with, so the reference energy comes from a single
    /// point at that geometry, written like the displaced points.
    fn opt_energy_is_reference(&self) -> bool {
        false
    }

    /// The geometry printed after an optimization marked as not converged.
    fn failed_opt_geom(&self, filename: &str) -> Option<Vec<Atom>> {
        let contents = read_to_string(format!("{filename}.out")).ok()?;
        if !contents
            .lines()
            .any(|l| l.trim().starts_with("PBQFF OPTIMIZATION FAILED"))
        {
            return None;
        }
        let atoms = parse_atoms(&contents)?;
        (!atoms.is_empty()).then_some(atoms)
    }

    fn associated_files(&self, job: &Job) -> Vec<String> {
        let filename = &job.filename;
        [".in", ".out", ".log"]
            .map(|extension| format!("{filename}{extension}"))
            .to_vec()
    }
}

fn parse_output(
    contents: &str,
    outfile: &str,
) -> Result<ProgramResult, ProgramError> {
    let mut energy = None;
    let mut time = None;
    let mut terminated = false;
    for line in contents.lines() {
        let line = line.trim();
        if line.starts_with("*** Psi4 encountered an error")
            || line.starts_with("PBQFF OPTIMIZATION FAILED")
        {
            return Err(ProgramError::ErrorInOutput(outfile.to_owned()));
        } else if let Some(rest) = line.strip_prefix("PBQFF ENERGY ") {
            energy = Some(rest.trim().parse::<f64>().map_err(|_| {
                ProgramError::EnergyParseError(outfile.to_owned())
            })?);
        } else if let Some(rest) =
            line.strip_prefix("Psi4 wall time for execution:")
        {
            time = parse_wall_time(rest.trim());
        } else if line.starts_with("*** Psi4 exiting successfully") {
            terminated = true;
        }
    }
    let (true, Some(energy)) = (terminated, energy) else {
        return Err(ProgramError::EnergyNotFound(outfile.to_owned()));
    };
    let Some(atoms) = parse_atoms(contents) else {
        return Err(ProgramError::GeomNotFound(outfile.to_owned()));
    };
    Ok(ProgramResult {
        energy,
        cart_geom: (!atoms.is_empty()).then_some(atoms),
        time: time.unwrap_or(0.0),
    })
}

/// The atoms of the `PBQFF ATOM` lines, moved back by [SHIFT], or None if one
/// of them cannot be read
fn parse_atoms(contents: &str) -> Option<Vec<Atom>> {
    let mut atoms = Vec::new();
    for line in contents.lines() {
        let Some(rest) = line.trim().strip_prefix("PBQFF ATOM ") else {
            continue;
        };
        let fields: Vec<&str> = rest.split_whitespace().collect();
        let [label, x, y, z] = fields[..] else {
            return None;
        };
        let (x, y, z) = (
            x.parse::<f64>().ok()?,
            y.parse::<f64>().ok()?,
            z.parse::<f64>().ok()?,
        );
        atoms.push(Atom::new_from_label(
            label,
            x - SHIFT[0],
            y - SHIFT[1],
            z - SHIFT[2],
        ));
    }
    Some(atoms)
}

/// Parse Psi4's wall time, `0:00:03.67` or `1 day, 2:03:04.50`, into seconds
fn parse_wall_time(s: &str) -> Option<f64> {
    let (days, hms) = match s.split_once(',') {
        Some((d, hms)) => {
            (d.split_whitespace().next()?.parse::<f64>().ok()?, hms)
        }
        None => (0.0, s),
    };
    let mut seconds = 0.0;
    for field in hms.trim().split(':') {
        seconds = 60.0 * seconds + field.parse::<f64>().ok()?;
    }
    Some(86_400.0 * days + seconds)
}
