//! Configuration settings for running a pbqff

use std::{
    fmt::{Debug, Display},
    fs::read_to_string,
    path::Path,
};

use serde::{Deserialize, Serialize};

mod coord_type;
pub use coord_type::*;

#[cfg(test)]
mod tests;

/// Templates can either be literal strings in the config file, or the name of a
/// file to be loaded
#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
#[serde(untagged)]
enum TemplateSrc {
    Literal(String),
    File { file: String },
}

impl TemplateSrc {
    /// Return the template text, reading it from disk for the `{ file = ...
    /// }` form. `key` is the input-file key this template came from, used in
    /// the error message.
    fn load(self, key: &str) -> Result<String, String> {
        match self {
            TemplateSrc::Literal(s) => Ok(s),
            TemplateSrc::File { file } => read_to_string(&file).map_err(|e| {
                format!("{key}: failed to read file {file:?}: {e}")
            }),
        }
    }
}

#[derive(Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    /// The initial geometry to use for the computation. Both XYZ and Z-matrix
    /// geometries are accepted.
    geometry: String,

    /// Whether or not to perform a geometry optimization on the input.
    /// Defaults to true.
    #[serde(default = "default_true")]
    optimize: bool,

    /// The molecular charge. This value can be spliced into the template using
    /// the {{.charge}} directive. Defaults to 0.
    #[serde(default)]
    charge: isize,

    /// The spin multiplicity (2S + 1). Defaults to 1. This value can be
    /// spliced into the template using the {{.mult}} directive, and 2S (what
    /// Molpro calls `spin`) using {{.spin}}.
    multiplicity: Option<usize>,

    /// The size of the displacement to take in the QFF coordinates. Defaults
    /// to 0.005.
    #[serde(default = "default_step_size")]
    step_size: f64,

    /// The interval in seconds to wait between loops checking if any jobs have
    /// finished. Defaults to 1 for the local queue and 60 otherwise.
    sleep_int: Option<usize>,

    /// The maximum number of jobs to submit at once, as determined by the
    /// number of individual input files. This distinction is important when
    /// chunk_size is greater than 1 because the maximum number of jobs
    /// submitted to the queue will be job_limit / chunk_size . Defaults to
    /// 1024.
    #[serde(default = "default_job_limit")]
    job_limit: usize,

    /// The number of individual calculations to bundle into a single queue
    /// submission. Defaults to 1.
    #[serde(default = "default_chunk_size")]
    chunk_size: usize,

    /// The type of coordinate to use in the QFF. Currently-supported values are
    /// "sic", "cart", and "normal". Note that SIC QFFs require an additional
    /// input file called intder.in to define the internal coordinates.
    coord_type: CoordType,

    /// The template input file for the quantum chemistry program. Supported
    /// formatting directives depend on the program in question. Molpro supports
    /// {{.geom}} for the geometry and {{.charge}} for the molecular charge,
    /// while Mopac expects a static template.
    template: TemplateSrc,

    /// An optional template file for the cubic and quartic portion of the QFF.
    /// If this is provided, the regular template is used only for the harmonic
    /// portion of the QFF, and this is used for the rest of the points.
    hybrid_template: Option<TemplateSrc>,

    /// The template input file for the queuing system. Supported formatting
    /// directives include {{.basename}} for the base name of the submit script,
    /// which is useful for naming the job in the queue, and {{.filename}} for
    /// the name of the quantum chemistry program input file. Not all program
    /// and queue combinations expand these, however.
    queue_template: Option<TemplateSrc>,

    /// Psi4 only: run every calculation on a GPU through cuEST. Defaults to
    /// false.
    #[serde(default)]
    gpu: bool,

    /// The queue template for gpu = true, so that one input file can switch
    /// between CPU and GPU with `gpu` alone. Defaults to queue_template if
    /// that is given, and otherwise to the bundled GPU template.
    gpu_queue_template: Option<TemplateSrc>,

    /// Psi4 only: if the geometry optimization runs out of steps without
    /// converging, continue the QFF from the last geometry it reached instead
    /// of stopping. Defaults to false.
    #[serde(default)]
    geom_opt_fail_continue: bool,

    /// The quantum chemistry program to use in running the QFF.
    /// Currently-supported values are "cfour", "dftb+", "molpro", "mopac",
    /// "orca", and "psi4".
    program: Program,

    /// The queuing system to use in running the QFF. Currently-supported values
    /// are "local", which uses bash to run computations directly, "pbs", and
    /// "slurm".
    queue: Queue,

    /// Submit this many chunks at a time as one Slurm or PBS job array (one
    /// array task per chunk) instead of one job per chunk. Defaults to 0,
    /// which turns arrays off. Slurm's default limit is 1001 tasks per array.
    #[serde(default)]
    array_size: usize,

    /// Whether to use finite differences or least-squares fitting for the
    /// potential energy surface. Currently normal coordinates are the only
    /// coord_type to use this option, so it has a default value of false,
    /// meaning use the fitted version of normal coordinates. Setting this
    /// option to true forces the use of finite differences for the normal
    /// coordinate QFF.
    findiff: Option<bool>,

    /// The interval at which to write checkpoint files. Every coordinate type
    /// will write an initial checkpoint (res.chk), but this interval determines
    /// whether or not checkpoints are written while the single-point energies
    /// are being run. A value of 0 will disable checkpoints entirely. This
    /// interval refers to the number of polling iterations that have occurred,
    /// not the number of jobs that have completed. The iteration count is shown
    /// in the log file when the number of jobs remaining is printed. Defaults
    /// to 0.
    #[serde(default)]
    check_int: usize,

    /// An optional vector of atomic masses to use for normal coordinate
    /// generation and Spectro. Must have one entry per atom.
    weights: Option<Vec<f64>>,

    /// An optional number of atoms to hold constant in the QFF displacements.
    /// These must come at the end of the geometry. Experimental
    dummy_atoms: Option<usize>,

    /// Resume a normal coordinate QFF from the initial HFF phase.
    #[serde(default)]
    norm_resume_hff: bool,
}

fn default_true() -> bool {
    true
}

fn default_step_size() -> f64 {
    0.005
}

fn default_job_limit() -> usize {
    1024
}

fn default_chunk_size() -> usize {
    1
}

#[derive(
    Default, Serialize, Deserialize, Debug, PartialEq, Eq, Clone, Copy,
)]
pub enum Program {
    #[serde(alias = "dftb+")]
    DFTBPlus,

    #[default]
    #[serde(alias = "mopac")]
    Mopac,

    #[serde(alias = "molpro")]
    Molpro,

    #[serde(alias = "cfour", alias = "CFOUR")]
    Cfour,

    #[serde(alias = "orca", alias = "ORCA")]
    Orca,

    #[serde(alias = "psi4", alias = "Psi4", alias = "PSI4")]
    Psi4,
}

impl Display for Program {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Program::Mopac => write!(f, "mopac"),
            Program::Molpro => write!(f, "molpro"),
            Program::DFTBPlus => write!(f, "dftb+"),
            Program::Cfour => write!(f, "cfour"),
            Program::Orca => write!(f, "orca"),
            Program::Psi4 => write!(f, "psi4"),
        }
    }
}

#[derive(
    Default, Serialize, Deserialize, Debug, PartialEq, Eq, Clone, Copy,
)]
pub enum Queue {
    #[serde(alias = "pbs")]
    Pbs,

    #[serde(alias = "slurm")]
    Slurm,

    #[default]
    #[serde(alias = "local")]
    Local,
}

impl Display for Queue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}",
            match self {
                Queue::Pbs => "pbs",
                Queue::Slurm => "slurm",
                Queue::Local => "local",
            }
        )
    }
}

/// Construct a full `Config` using [Config::load] on a TOML file or use
/// [Config::new] and the Builder pattern
#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Debug)]
#[serde(try_from = "RawConfig")]
pub struct Config {
    /// the geometry to start with. Parsed from a string using
    /// [psqs::geom::Geom]'s implementation of [std::str::FromStr]
    pub geometry: psqs::geom::Geom,

    /// whether or not to optimize the structure before running the QFF
    pub optimize: bool,

    /// charge on the molecule
    pub charge: isize,

    /// spin multiplicity (2S + 1) of the molecule
    pub multiplicity: usize,

    /// distance in Å to displace the atoms
    pub step_size: f64,

    /// whether to use SICs or Cartesian coordinates
    pub coord_type: CoordType,

    /// the template to use for the quantum chemistry program
    pub template: String,

    /// optional quantum chemistry program template to use for the cubic and
    /// quartic force constants. only used for finite-difference normal
    /// coordinate QFFs. If not supplied, this defaults to the same value as
    /// `template`
    pub hybrid_template: String,

    /// The optional template to use for the queuing system. If this is not
    /// provided, [`Config::resolved_queue_template`] returns the bundled
    /// default for the selected program and queue.
    pub queue_template: Option<String>,

    /// Psi4 only: run every calculation on a GPU through cuEST
    pub gpu: bool,

    /// the queue template for `gpu` = true. If not provided,
    /// [`Config::resolved_queue_template`] uses `queue_template` or the
    /// bundled GPU template.
    pub gpu_queue_template: Option<String>,

    /// Psi4 only: continue from the last geometry of an optimization that
    /// ran out of steps, instead of stopping
    pub geom_opt_fail_continue: bool,

    /// the quantum chemistry program to use, as deserialized from [Program]
    pub program: Program,

    /// the type of queuing system to use. options supported currently are pbs
    /// and slurm, as deserialized from [Queue]
    pub queue: Queue,

    /// how long to sleep between intervals polling running jobs
    pub sleep_int: usize,

    /// limit for the number of jobs to run at once
    pub job_limit: usize,

    /// the number of jobs to include a single submit script
    pub chunk_size: usize,

    /// the number of chunks to submit together as one job array. 0 means no
    /// arrays
    pub array_size: usize,

    /// whether to use finite differences or a least-squares fitting to obtain
    /// the force constants. currently this only affects normal coordinates.
    /// defaults to false
    pub findiff: bool,

    /// interval for dumping checkpoint files. 0 means no checkpoints
    pub check_int: usize,

    /// atomic masses to use for the QFF. really only matters for normal
    /// coordinates. must have the same length as the number of atoms, which is
    /// checked when the input file is loaded
    pub weights: Option<Vec<f64>>,

    pub dummy_atoms: Option<usize>,

    pub norm_resume_hff: bool,
}

impl TryFrom<RawConfig> for Config {
    type Error = String;

    fn try_from(rc: RawConfig) -> Result<Self, Self::Error> {
        let geometry: psqs::geom::Geom = rc
            .geometry
            .parse()
            .map_err(|e| format!("geometry: failed to parse: {e:?}"))?;
        let multiplicity = rc.multiplicity.unwrap_or(1);
        if multiplicity == 0 {
            return Err("multiplicity must be at least 1 (2S + 1)".to_owned());
        }
        let template = rc.template.load("template")?;
        let hybrid_template = match rc.hybrid_template {
            Some(t) => t.load("hybrid_template")?,
            None => template.clone(),
        };
        let queue_template = rc
            .queue_template
            .map(|t| t.load("queue_template"))
            .transpose()?;
        let gpu_queue_template = rc
            .gpu_queue_template
            .map(|t| t.load("gpu_queue_template"))
            .transpose()?;
        if rc.geom_opt_fail_continue && rc.program != Program::Psi4 {
            return Err(format!(
                "geom_opt_fail_continue needs program = \"psi4\": only \
                 Psi4 reports where an optimization that did not converge \
                 stopped. With {}, put the geometry to start from in the \
                 input file and set optimize = false",
                rc.program
            ));
        }
        if rc.gpu && rc.program != Program::Psi4 {
            return Err(format!(
                "gpu = true needs program = \"psi4\" (GPU calculations go \
                 through Psi4's cuEST interface), not {}",
                rc.program
            ));
        }

        check_multiplicity(rc.program, multiplicity, &template)?;
        if rc.program == Program::Orca {
            check_orca(&geometry, &template, &hybrid_template)?;
        }
        if rc.program == Program::Psi4 {
            check_psi4(&geometry, rc.gpu, &template, &hybrid_template)?;
        }
        let template = fill_spin(&template, multiplicity);
        let hybrid_template = fill_spin(&hybrid_template, multiplicity);

        if let Some(w) = &rc.weights {
            let natoms = count_atoms(&geometry);
            if w.len() != natoms {
                return Err(format!(
                    "weights has {} entries but the geometry has {natoms} \
                     atoms; give one mass per atom, in the same order as the \
                     geometry",
                    w.len()
                ));
            }
        }

        let sleep_int = rc.sleep_int.unwrap_or(match rc.queue {
            Queue::Local => 1,
            Queue::Pbs | Queue::Slurm => 60,
        });

        Ok(Self {
            geometry,
            optimize: rc.optimize,
            charge: rc.charge,
            multiplicity,
            step_size: rc.step_size,
            coord_type: rc.coord_type,
            hybrid_template,
            template,
            program: rc.program,
            sleep_int,
            job_limit: rc.job_limit,
            chunk_size: rc.chunk_size,
            array_size: rc.array_size,
            queue: rc.queue,
            findiff: rc.findiff.unwrap_or(false),
            check_int: rc.check_int,
            queue_template,
            gpu: rc.gpu,
            gpu_queue_template,
            geom_opt_fail_continue: rc.geom_opt_fail_continue,
            weights: rc.weights,
            dummy_atoms: rc.dummy_atoms,
            norm_resume_hff: rc.norm_resume_hff,
        })
    }
}

/// Count the atoms in `geom`. For a Z-matrix this is the number of non-empty
/// lines before the first blank line (the variable definitions follow it),
/// not counting dummy atoms (`X`).
fn count_atoms(geom: &psqs::geom::Geom) -> usize {
    match geom {
        psqs::geom::Geom::Xyz(atoms) => atoms.len(),
        psqs::geom::Geom::Zmat(z) => z
            .lines()
            .map(str::trim)
            .skip_while(|l| l.is_empty())
            .take_while(|l| !l.is_empty())
            .filter(|l| {
                let sym = l.split_whitespace().next().unwrap_or("");
                !sym.eq_ignore_ascii_case("x")
            })
            .count(),
    }
}

/// Replace the `{{.mult}}` (2S + 1) and `{{.spin}}` (2S) directives in a
/// program template.
fn fill_spin(template: &str, multiplicity: usize) -> String {
    template
        .replace("{{.mult}}", &multiplicity.to_string())
        .replace("{{.spin}}", &(multiplicity - 1).to_string())
}

/// Make sure a non-singlet multiplicity actually reaches the program, rather
/// than silently running a singlet.
fn check_multiplicity(
    program: Program,
    multiplicity: usize,
    template: &str,
) -> Result<(), String> {
    if multiplicity == 1 {
        return Ok(());
    }
    if template.contains("{{.mult}}") || template.contains("{{.spin}}") {
        return Ok(());
    }
    // MOPAC takes the multiplicity as a keyword instead
    if program == Program::Mopac {
        const KEYWORDS: [&str; 6] =
            ["DOUBLET", "TRIPLET", "QUARTET", "QUINTET", "SEXTET", "MS="];
        let upper = template.to_uppercase();
        if KEYWORDS.iter().any(|k| upper.contains(k)) {
            return Ok(());
        }
        return Err(format!(
            "multiplicity = {multiplicity}, but the MOPAC template has no \
             spin-state keyword. Add one (for example DOUBLET or TRIPLET, \
             usually with UHF) to the template"
        ));
    }
    Err(format!(
        "multiplicity = {multiplicity}, but the template never uses it, so \
         the {program} jobs would run with the program's default spin. Put \
         {{{{.mult}}}} (2S + 1) or {{{{.spin}}}} (2S, e.g. Molpro's spin=) in \
         the template where the multiplicity goes"
    ))
}

/// Catch ORCA inputs that cannot work before anything runs: pbqff passes
/// ORCA Cartesian coordinates only, through `{{.geom}}`.
fn check_orca(
    geometry: &psqs::geom::Geom,
    template: &str,
    hybrid_template: &str,
) -> Result<(), String> {
    if geometry.is_zmat() {
        return Err("ORCA needs the geometry as Cartesian (XYZ) \
                    coordinates in Å; pbqff cannot pass a Z-matrix to ORCA"
            .to_owned());
    }
    for (key, t) in
        [("template", template), ("hybrid_template", hybrid_template)]
    {
        if !t.contains("{{.geom}}") {
            return Err(format!(
                "the ORCA {key} has no {{{{.geom}}}}, so the jobs would have \
                 no geometry. Put it in the coordinate block:\n\
                 * xyz {{{{.charge}}}} 1\n{{{{.geom}}}}\n*"
            ));
        }
    }
    Ok(())
}

/// Catch Psi4 inputs that cannot work, or would quietly give a wrong QFF,
/// before anything runs.
fn check_psi4(
    geometry: &psqs::geom::Geom,
    gpu: bool,
    template: &str,
    hybrid_template: &str,
) -> Result<(), String> {
    if geometry.is_zmat() {
        return Err("Psi4 needs the geometry as Cartesian (XYZ) coordinates \
                    in Å; pbqff cannot pass a Z-matrix to Psi4"
            .to_owned());
    }
    for (key, t) in
        [("template", template), ("hybrid_template", hybrid_template)]
    {
        for (directive, what) in [
            ("{{.geom}}", "inside the molecule block, where the atoms go"),
            (
                "{{.procedure}}",
                "where the calculation goes, as in {{.procedure}}('b3lyp')",
            ),
        ] {
            if !t.contains(directive) {
                return Err(format!(
                    "the Psi4 {key} has no {directive}; put it {what}"
                ));
            }
        }
        // the template's code, without comments
        let code: String = t
            .lines()
            .map(|l| l.split('#').next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n")
            .to_lowercase();
        let call = regex::Regex::new(
            r"\b(optimize|opt|frequency|frequencies|freq|hessian|gradient)\s*\(",
        )
        .unwrap();
        if let Some(m) = call.find(&code) {
            return Err(format!(
                "the Psi4 {key} calls {}...), which would run for every \
                 point; write the calculation as {{{{.procedure}}}}('method') \
                 and pbqff makes it energy, optimize or frequency as needed",
                m.as_str()
            ));
        }
        if regex::Regex::new(r"\bunits\s+(bohr|au|a\.u\.)")
            .unwrap()
            .is_match(&code)
        {
            return Err(format!(
                "the Psi4 {key} sets the units to bohr, but pbqff writes the \
                 geometry in Å (and adds units angstrom itself)"
            ));
        }
        if code.contains("use_cuest") {
            return Err(format!(
                "the Psi4 {key} sets use_cuest; leave it out and set gpu = \
                 true (or false) in the input file instead"
            ));
        }
        if !gpu && code.contains("cuest") {
            return Err(format!(
                "the Psi4 {key} sets cuEST options, but gpu = false, so the \
                 jobs run on the CPU. Set gpu = true or remove them"
            ));
        }
        if gpu {
            let scf_type =
                regex::Regex::new(r"\bscf_type\s+([a-z0-9_+]+)").unwrap();
            for c in scf_type.captures_iter(&code) {
                if !matches!(&c[1], "df" | "mem_df" | "disk_df") {
                    return Err(format!(
                        "the Psi4 {key} sets scf_type {}, but cuEST only \
                         gives right energies with density fitting (scf_type \
                         df, the default)",
                        &c[1]
                    ));
                }
            }
        }
    }
    Ok(())
}

macro_rules! int_builders {
    ($($name: ident$(,)*)*) => {
        $(pub fn $name(mut self, i: usize) -> Self {
            self.$name = i;
            self
        })*
    }
}

impl Config {
    /// Construct a [Config] with default values for `step_size` (0.005 Å),
    /// `hybrid_template` (`template`), `queue_template` (`None`), `sleep_int`
    /// (1 second), `job_limit` (128), `chunk_size` (1), `findiff` (`true`), and
    /// `check_int` (0; disabled)
    pub fn new(
        geometry: psqs::geom::Geom,
        optimize: bool,
        charge: isize,
        coord_type: CoordType,
        template: String,
        program: Program,
        queue: Queue,
    ) -> Self {
        Self {
            geometry,
            optimize,
            charge,
            multiplicity: 1,
            step_size: 0.005,
            coord_type,
            template: template.clone(),
            hybrid_template: template,
            queue_template: None,
            gpu: false,
            gpu_queue_template: None,
            geom_opt_fail_continue: false,
            program,
            queue,
            sleep_int: 1,
            job_limit: 128,
            chunk_size: 1,
            array_size: 0,
            findiff: true,
            check_int: 0,
            weights: None,
            dummy_atoms: None,
            norm_resume_hff: false,
        }
    }

    pub fn step_size(mut self, step_size: f64) -> Self {
        self.step_size = step_size;
        self
    }

    pub fn hybrid_template(mut self, t: String) -> Self {
        self.hybrid_template = t;
        self
    }

    pub fn queue_template(mut self, t: Option<String>) -> Self {
        self.queue_template = t;
        self
    }

    /// Return the explicitly configured queue template or the bundled default
    /// for the selected program and queue. With `gpu`, that is
    /// `gpu_queue_template`, then `queue_template`, then the bundled GPU
    /// template.
    #[must_use]
    pub fn resolved_queue_template(&self) -> String {
        use psqs::queue::templates;
        if self.gpu {
            return self
                .gpu_queue_template
                .clone()
                .or_else(|| self.queue_template.clone())
                .unwrap_or_else(|| {
                    match self.queue {
                        Queue::Pbs => templates::PBS_PSI4_GPU,
                        Queue::Slurm => templates::SLURM_PSI4_GPU,
                        Queue::Local => templates::LOCAL_PSI4,
                    }
                    .to_owned()
                });
        }
        self.queue_template.clone().unwrap_or_else(|| {
            match (self.queue, self.program) {
                (Queue::Pbs, Program::Mopac) => templates::PBS_MOPAC,
                (Queue::Pbs, Program::Molpro) => templates::PBS_MOLPRO,
                (Queue::Pbs, Program::DFTBPlus) => templates::PBS_DFTBPLUS,
                (Queue::Pbs, Program::Cfour) => templates::PBS_CFOUR,
                (Queue::Pbs, Program::Orca) => templates::PBS_ORCA,
                (Queue::Pbs, Program::Psi4) => templates::PBS_PSI4,
                (Queue::Slurm, Program::Mopac) => templates::SLURM_MOPAC,
                (Queue::Slurm, Program::Molpro) => templates::SLURM_MOLPRO,
                (Queue::Slurm, Program::DFTBPlus) => templates::SLURM_DFTBPLUS,
                (Queue::Slurm, Program::Cfour) => templates::SLURM_CFOUR,
                (Queue::Slurm, Program::Orca) => templates::SLURM_ORCA,
                (Queue::Slurm, Program::Psi4) => templates::SLURM_PSI4,
                (Queue::Local, Program::Mopac) => templates::LOCAL_MOPAC,
                (Queue::Local, Program::Molpro) => templates::LOCAL_MOLPRO,
                (Queue::Local, Program::DFTBPlus) => templates::LOCAL_DFTBPLUS,
                (Queue::Local, Program::Cfour) => templates::LOCAL_CFOUR,
                (Queue::Local, Program::Orca) => templates::LOCAL_ORCA,
                (Queue::Local, Program::Psi4) => templates::LOCAL_PSI4,
            }
            .to_owned()
        })
    }

    int_builders!(sleep_int, job_limit, chunk_size, check_int);

    pub fn findiff(mut self, b: bool) -> Self {
        self.findiff = b;
        self
    }

    /// Load a [Config] from the TOML file `filename`, returning a message
    /// describing the problem if the file cannot be read or is invalid.
    pub fn try_load<P>(filename: P) -> Result<Self, String>
    where
        P: AsRef<Path> + Debug,
    {
        let name = filename.as_ref().display().to_string();
        let contents = std::fs::read_to_string(&filename)
            .map_err(|e| format!("failed to read input file {name}: {e}"))?;
        let ret: Self = toml::from_str(&contents)
            .map_err(|e| format!("error in input file {name}:\n{e}"))?;
        ret.validate()?;
        Ok(ret)
    }

    /// Like [Config::try_load], but prints the error and exits instead of
    /// returning it.
    pub fn load<P>(filename: P) -> Self
    where
        P: AsRef<Path> + Debug,
    {
        match Self::try_load(filename) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    }

    /// check that the settings in `self` make any sense. currently only check
    /// that job_limit is greater than chunk size
    fn validate(&self) -> Result<(), String> {
        if self.job_limit < self.chunk_size {
            return Err(format!(
                "job_limit ({}) must be at least chunk_size ({})",
                self.job_limit, self.chunk_size
            ));
        }
        if self.chunk_size == 0 {
            return Err("chunk_size must be at least 1".to_owned());
        }
        if self.step_size <= 0.0 {
            return Err(format!(
                "step_size must be positive, got {}",
                self.step_size
            ));
        }
        Ok(())
    }
}

impl std::fmt::Display for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Config {
            geometry,
            optimize,
            charge,
            multiplicity,
            step_size,
            coord_type,
            template,
            hybrid_template,
            queue_template,
            gpu,
            gpu_queue_template,
            geom_opt_fail_continue,
            program,
            queue,
            sleep_int,
            job_limit,
            chunk_size,
            array_size,
            findiff,
            check_int,
            weights,
            dummy_atoms,
            norm_resume_hff,
        } = self;
        write!(
            f,
            "
Configuration Options:
geometry = {{
{geometry}
}}
optimize = {optimize}
charge = {charge}
multiplicity = {multiplicity}
step_size = {step_size}
coord_type = {coord_type}
template = {template}
hybrid_template = {hybrid_template}
queue_template = {}
program = {program}
queue = {queue}
sleep_int = {sleep_int}
job_limit = {job_limit}
chunk_size = {chunk_size}
array_size = {array_size}
findiff = {findiff}
check_int = {check_int}
dummy_atoms = {dummy_atoms:?}
norm_resume_hff = {norm_resume_hff}
",
            queue_template.as_ref().unwrap_or(&String::new()),
        )?;
        // only for Psi4, so the output for the other programs is unchanged
        if *program == Program::Psi4 {
            writeln!(f, "gpu = {gpu}")?;
            writeln!(f, "geom_opt_fail_continue = {geom_opt_fail_continue}")?;
            if let Some(t) = gpu_queue_template {
                writeln!(f, "gpu_queue_template = {t}")?;
            }
        }
        if let Some(ws) = weights {
            write!(f, "weights = [ ")?;
            for w in ws {
                write!(f, "{w}, ")?;
            }
            writeln!(f, "]")?;
        }
        Ok(())
    }
}
