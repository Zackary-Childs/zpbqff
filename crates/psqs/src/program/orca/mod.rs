use std::{
    fs::{File, read_to_string},
    io::Write,
    sync::LazyLock,
};

use regex::Regex;
use symm::Atom;

use crate::geom::{Geom, geom_string};

use super::{Job, Procedure, Program, ProgramError, ProgramResult};

#[cfg(test)]
mod tests;

/// ORCA input and output support.
#[derive(Debug, Clone, Copy, Default)]
pub struct Orca;

impl Program for Orca {
    fn command(&self, filename: &str) -> String {
        format!("$ORCA_CMD {filename}.inp > {filename}.out 2>&1")
    }

    fn infile(&self, job: &Job) -> String {
        job.filename.clone() + ".inp"
    }

    fn extension(&self) -> &'static str {
        "inp"
    }

    /// Write an ORCA input file from the template, which may contain
    /// `{{.geom}}` (on its own line, or followed by the closing `*`) and
    /// `{{.charge}}`. For example:
    ///
    /// ```text
    /// ! B3LYP def2-SVP VeryTightSCF TightOpt Freq
    /// * xyz {{.charge}} 1
    /// {{.geom}}
    /// *
    /// ```
    ///
    /// The optimization and frequency keywords on the `!` lines (`Opt`,
    /// `TightOpt`, `VeryTightOpt`, ..., `Freq`, `NumFreq`, `AnFreq`) are
    /// only used where they belong: the optimization gets all of them (and
    /// `VeryTightOpt` if the template has no optimization keyword), the
    /// single points get none of them, and a frequency calculation gets the
    /// frequency keywords (or `Freq`). So `Opt Freq` in the template runs the
    /// frequencies after the optimization, without making every single
    /// point compute frequencies too.
    ///
    /// Older templates with `{{.procedure}}` give the same inputs as before:
    /// it still becomes `Opt`, `Freq`, or nothing for a single point, and
    /// since the template has no other optimization or frequency keywords,
    /// nothing else changes.
    fn write_input(&self, job: &Job, proc: Procedure) {
        let geom = match &job.geom {
            Geom::Xyz(_) => geom_string(&job.geom),
            Geom::Zmat(_) => {
                panic!("PBQFF does not support ORCA Z-matrix input")
            }
        };
        let procedure = match proc {
            Procedure::Opt => "Opt",
            Procedure::Freq => "Freq",
            Procedure::SinglePt => "",
        };
        let body = job
            .template
            .header
            .replace("{{.procedure}}", procedure)
            .replace("{{.charge}}", &job.charge.to_string());
        let body = procedure_keywords(&body, proc);
        // geom_string ends with a newline, so a {{.geom}} on its own line
        // must not add another one before the closing *
        let body = body
            .replace("{{.geom}}\n", &geom)
            .replace("{{.geom}}", &geom);

        let filename = self.infile(job);
        let mut file = File::create(&filename)
            .unwrap_or_else(|e| panic!("failed to create {filename} with {e}"));
        write!(file, "{body}").expect("failed to write ORCA input file");
    }

    /// Read the last `FINAL SINGLE POINT ENERGY` from a completed output.
    /// An explicitly printed `PBQFF = <energy>` value takes precedence, which
    /// allows ORCA Compound workflows to select a derived energy.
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

    /// ORCA's final energy evaluation after an optimization does not always
    /// match a single point with the same input at the same geometry: with
    /// B3LYP in ORCA 6.1 it was 1.7e-6 Eh higher, which shifted the harmonic
    /// frequencies of water by up to 75 cm-1 and ruined the quartic force
    /// constants. The displaced single points need a reference energy
    /// computed exactly like them.
    fn opt_energy_is_reference(&self) -> bool {
        false
    }

    fn associated_files(&self, job: &Job) -> Vec<String> {
        let filename = &job.filename;
        [
            ".inp",
            ".out",
            ".bibtex",
            ".engrad",
            ".gbw",
            ".hess",
            ".opt",
            ".property.txt",
            ".vibspectrum",
            ".xtbrestart",
            ".xyz",
            "_trj.xyz",
        ]
        .map(|extension| format!("{filename}{extension}"))
        .to_vec()
    }
}

/// An optimization keyword: `Opt`, `TightOpt`, `VeryTightOpt`, `COpt`,
/// `OptTS`, ...
fn is_opt_keyword(word: &str) -> bool {
    let w = word.to_ascii_lowercase();
    w.ends_with("opt") || w.starts_with("opt")
}

/// A frequency keyword: `Freq`, `NumFreq`, `AnFreq`
fn is_freq_keyword(word: &str) -> bool {
    word.to_ascii_lowercase().ends_with("freq")
}

/// The keywords on the simple-input (`!`) lines of `body`
fn simple_keywords(body: &str) -> impl Iterator<Item = &str> {
    body.lines()
        .filter_map(|line| line.trim_start().strip_prefix('!'))
        .flat_map(|rest| {
            rest.split('#').next().unwrap_or("").split_whitespace()
        })
}

/// `body` without the keywords on its `!` lines for which `drop` is true.
/// Lines left without keywords are removed; other lines are kept as they are.
fn drop_keywords(body: &str, drop: impl Fn(&str) -> bool) -> String {
    let mut out = String::with_capacity(body.len());
    for line in body.split_inclusive('\n') {
        let Some(rest) = line.trim_start().strip_prefix('!') else {
            out.push_str(line);
            continue;
        };
        let (words, comment) = match rest.find('#') {
            Some(i) => (&rest[..i], rest[i..].trim_end()),
            None => (rest, ""),
        };
        if !words.split_whitespace().any(&drop) {
            out.push_str(line);
            continue;
        }
        let kept: Vec<&str> =
            words.split_whitespace().filter(|w| !drop(w)).collect();
        if kept.is_empty() {
            continue;
        }
        out.push('!');
        for word in kept {
            out.push(' ');
            out.push_str(word);
        }
        if !comment.is_empty() {
            out.push(' ');
            out.push_str(comment);
        }
        out.push('\n');
    }
    out
}

/// Use the optimization and frequency keywords of the template only for
/// the calculations they belong to; see [Orca::write_input].
fn procedure_keywords(body: &str, proc: Procedure) -> String {
    let has_opt = simple_keywords(body).any(is_opt_keyword);
    let has_freq = simple_keywords(body).any(is_freq_keyword);
    match proc {
        Procedure::Opt if has_opt => body.to_owned(),
        Procedure::Opt => format!("! VeryTightOpt\n{body}"),
        Procedure::Freq => {
            let body = drop_keywords(body, is_opt_keyword);
            if has_freq {
                body
            } else {
                format!("! Freq\n{body}")
            }
        }
        Procedure::SinglePt => {
            drop_keywords(body, |w| is_opt_keyword(w) || is_freq_keyword(w))
        }
    }
}

fn parse_output(
    contents: &str,
    outfile: &str,
) -> Result<ProgramResult, ProgramError> {
    static ERROR_REGEXES: LazyLock<[Regex; 2]> = LazyLock::new(|| {
        [
        Regex::new("(?i)panic").unwrap(),
        Regex::new(
            r"(?i)input error|error \(orca_main\)|orca finished by error termination|optimization did not converge",
        )
        .unwrap(),
    ]
    });

    let [panic_re, error_re] = &*ERROR_REGEXES;
    if panic_re.is_match(contents) {
        panic!("panic requested in read_output");
    }
    if error_re.is_match(contents) {
        return Err(ProgramError::ErrorInOutput(outfile.to_owned()));
    }

    let mut energy = None;
    let mut pbqff_energy = None;
    let mut time = None;
    let mut terminated = false;
    let mut geom_state = GeomState::None;
    let mut atoms = Vec::new();
    // After an optimization, the geometry and energy are the first ones
    // printed at the stationary point. Anything later, such as a numerical
    // frequency calculation, may print others.
    let mut at_stationary_point = false;
    let mut final_geom = false;
    let mut final_energy = false;

    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.contains("FINAL ENERGY EVALUATION AT THE STATIONARY POINT") {
            at_stationary_point = true;
            atoms.clear();
            continue;
        }
        if trimmed == "CARTESIAN COORDINATES (ANGSTROEM)" && !final_geom {
            atoms.clear();
            geom_state = GeomState::Header;
            continue;
        }

        match geom_state {
            GeomState::Header => {
                if trimmed.starts_with('-') {
                    geom_state = GeomState::Atoms;
                }
                continue;
            }
            GeomState::Atoms if trimmed.is_empty() => {
                geom_state = GeomState::None;
                continue;
            }
            GeomState::Atoms => {
                let mut fields = line.split_ascii_whitespace();
                let (Some(label), Some(x), Some(y), Some(z)) = (
                    fields.next(),
                    fields.next(),
                    fields.next(),
                    fields.next(),
                ) else {
                    atoms.clear();
                    geom_state = GeomState::None;
                    continue;
                };
                let (Ok(x), Ok(y), Ok(z)) = (x.parse(), y.parse(), z.parse())
                else {
                    atoms.clear();
                    geom_state = GeomState::None;
                    continue;
                };
                atoms.push(Atom::new_from_label(label, x, y, z));
                continue;
            }
            GeomState::None => {}
        }
        if at_stationary_point && !atoms.is_empty() {
            final_geom = true;
        }

        if line.trim_start().starts_with("PBQFF =") {
            pbqff_energy = parse_last_float(line, outfile)?;
        } else if line.trim_start().starts_with("FINAL SINGLE POINT ENERGY")
            && !final_energy
        {
            energy = parse_last_float(line, outfile)?;
            final_energy = at_stationary_point;
        } else if line.trim_start().starts_with("TOTAL RUN TIME:") {
            time = parse_run_time(line);
        } else if line.contains("****ORCA TERMINATED NORMALLY****") {
            terminated = true;
        }
    }

    let imaginary = imaginary_modes(contents);
    if imaginary > 0 {
        log::warn!(
            "{outfile}: the frequency calculation found {imaginary} \
             imaginary mode(s), so this geometry is not a minimum"
        );
    }

    let energy = pbqff_energy.or(energy);
    let (Some(energy), Some(time)) = (energy, time) else {
        return Err(ProgramError::EnergyNotFound(outfile.to_owned()));
    };
    if !terminated {
        return Err(ProgramError::EnergyNotFound(outfile.to_owned()));
    }

    Ok(ProgramResult {
        energy,
        cart_geom: (!atoms.is_empty()).then_some(atoms),
        time,
    })
}

/// The number of imaginary modes in the frequency calculation in `contents`,
/// if there is one.
fn imaginary_modes(contents: &str) -> usize {
    contents.matches("***imaginary mode***").count()
}

fn parse_last_float(
    line: &str,
    outfile: &str,
) -> Result<Option<f64>, ProgramError> {
    line.split_ascii_whitespace()
        .next_back()
        .map(str::parse)
        .transpose()
        .map_err(|_| ProgramError::EnergyParseError(outfile.to_owned()))
}

#[derive(Clone, Copy)]
enum GeomState {
    None,
    Header,
    Atoms,
}

fn parse_run_time(line: &str) -> Option<f64> {
    let fields: Vec<_> = line.split_ascii_whitespace().skip(3).collect();
    let mut total = 0.0;
    for pair in fields.chunks_exact(2) {
        let value: f64 = pair[0].parse().ok()?;
        total += match pair[1] {
            "days" => value * 86_400.0,
            "hours" => value * 3_600.0,
            "minutes" => value * 60.0,
            "seconds" => value,
            "msec" => value / 1_000.0,
            _ => return None,
        };
    }
    Some(total)
}
