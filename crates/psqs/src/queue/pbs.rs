use std::path::Path;
use std::time::Duration;
use std::{collections::HashSet, process::Command};

use crate::program::Program;
use crate::queue::Queue;

/// Pbs is a type for holding the information for submitting a pbs job.
/// `filename` is the name of the Pbs submission script
#[derive(Debug)]
pub struct Pbs {
    pub chunk_size: usize,
    pub job_limit: usize,
    pub sleep_int: usize,
    pub dir: &'static str,
    pub no_del: bool,
    pub template: String,
    pub array_size: usize,
}

impl Pbs {
    pub fn new(
        chunk_size: usize,
        job_limit: usize,
        sleep_int: usize,
        dir: &'static str,
        no_del: bool,
        template: String,
    ) -> Self {
        Self {
            chunk_size,
            job_limit,
            sleep_int,
            dir,
            no_del,
            template,
            array_size: 0,
        }
    }

    /// Submit `n` chunks at a time as one job array (0 or 1 turns arrays
    /// off). The server's max_array_size limits how large this can be.
    pub fn with_array_size(mut self, n: usize) -> Self {
        self.array_size = n;
        self
    }
}

/// Submit a PBS command with bounded retries.
fn submit_inner(
    cmd: &mut Command,
    sleep_int: usize,
) -> std::io::Result<String> {
    let mut retries = 5;
    loop {
        match cmd.output() {
            Ok(s) => {
                if !s.status.success() {
                    if retries > 0 {
                        eprintln!(
                            "qsub failed with output: {s:#?}, \
				   retrying {retries} more times"
                        );
                        retries -= 1;
                        std::thread::sleep(Duration::from_secs(
                            sleep_int as u64,
                        ));
                        continue;
                    }
                    panic!("qsub failed with output: {s:#?}");
                }
                let raw =
                    std::str::from_utf8(&s.stdout).unwrap().trim().to_string();
                return Ok(crate::queue::base_job_id(
                    raw.split_whitespace().last().unwrap_or("no jobid"),
                ));
            }
            Err(e) => return Err(e),
        }
    }
}

impl Queue for Pbs {
    fn script_ext(&self) -> &'static str {
        "pbs"
    }

    fn template(&self) -> &str {
        &self.template
    }

    /// Molpro 2022 requires submission from the script's directory. Other
    /// programs use the normal `qsub path/to/script` form.
    fn submit(&self, program: &dyn Program, filename: &str) -> String {
        let mut cmd = Command::new(self.submit_command());
        if program.submit_from_script_dir() {
            let path = Path::new(filename);
            let dir = path.parent().unwrap();
            let base = path.file_name().unwrap();
            cmd.arg(base).current_dir(dir);
        } else {
            cmd.arg(filename);
        }
        submit_inner(&mut cmd, self.sleep_int).unwrap()
    }

    fn run_in_script_dir(&self, program: &dyn Program) -> bool {
        program.submit_from_script_dir()
    }

    fn submit_command(&self) -> &str {
        "qsub"
    }

    fn array_size(&self) -> usize {
        self.array_size
    }

    fn array_directive(&self, ntasks: usize) -> Option<String> {
        Some(format!("#PBS -J 0-{}", ntasks - 1))
    }

    fn array_index_var(&self) -> &'static str {
        "PBS_ARRAY_INDEX"
    }

    fn array_output_suffix(&self) -> &'static str {
        "_^array_index^.out"
    }

    fn chunk_size(&self) -> usize {
        self.chunk_size
    }

    fn job_limit(&self) -> usize {
        self.job_limit
    }

    fn sleep_int(&self) -> usize {
        self.sleep_int
    }

    fn dir(&self) -> &str {
        self.dir
    }

    /// run `qstat -u $USER`. form of the output is:
    ///
    /// maple:
    ///                                                     Req'd  Req'd   Elap
    /// Job ID  Username Queue    Jobname    SessID NDS TSK Memory Time  S Time
    /// ------- -------- -------- ---------- ------ --- --- ------ ----- - -----
    /// 819446  user     queue    C6HNpts      5085   1   1    8gb 26784 R 00:00
    fn stat_cmd(&self) -> String {
        let user = std::env::var("USER").expect("couldn't find $USER env var");
        let status = match Command::new("qstat").args(["-u", &user]).output() {
            Ok(status) => status,
            Err(e) => panic!("failed to run `qstat -u {user}` with {e}"),
        };
        String::from_utf8(status.stdout).expect("failed to parse qstat output")
    }

    fn status(&self) -> HashSet<String> {
        parse_qstat(&self.stat_cmd())
    }

    /// Like [Self::status], but None if qstat keeps failing, so that a busy
    /// server does not make every job look finished
    fn poll_status(&self) -> Option<HashSet<String>> {
        let user = std::env::var("USER").expect("couldn't find $USER env var");
        let mut wait = 1;
        for attempt in 1..=STATUS_ATTEMPTS {
            match Command::new("qstat").args(["-u", &user]).output() {
                Ok(out) if out.status.success() => {
                    return Some(parse_qstat(&String::from_utf8_lossy(
                        &out.stdout,
                    )));
                }
                Ok(out) => log::warn!(
                    "qstat failed (attempt {attempt}/{STATUS_ATTEMPTS}): {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ),
                Err(e) => log::warn!(
                    "failed to run qstat (attempt {attempt}/{STATUS_ATTEMPTS}): \
                     {e}"
                ),
            }
            if attempt < STATUS_ATTEMPTS {
                std::thread::sleep(Duration::from_secs(wait));
                wait *= 2;
            }
        }
        None
    }

    fn no_del(&self) -> bool {
        self.no_del
    }
}

/// how many times to try qstat before giving up for this check
const STATUS_ATTEMPTS: u64 = 4;

/// The jobs in `qstat -u $USER` output. Lines that do not look like jobs are
/// skipped with a warning instead of stopping pbqff.
fn parse_qstat(out: &str) -> HashSet<String> {
    let mut ret = HashSet::new();
    // skip to the end of the header
    let lines = out
        .lines()
        .skip_while(|l| !l.contains("-----------"))
        .skip(1);
    for line in lines {
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.len() != 11 {
            if !line.trim().is_empty() {
                log::warn!(
                    "skipping unexpected line in qstat output: `{line}`"
                );
            }
            continue;
        }
        // arrays show up as 12345[].maple; jobs in an array are tracked by
        // the array's ID
        ret.insert(crate::queue::base_job_id(fields[0]));
    }
    ret
}

#[cfg(test)]
mod tests {
    use insta::assert_snapshot;

    use crate::{
        program::{
            cfour::Cfour, dftbplus::DFTBPlus, molpro::Molpro, mopac::Mopac,
            orca::Orca, psi4::Psi4,
        },
        queue::templates,
    };

    use super::*;

    fn pbs(template: &str) -> Pbs {
        Pbs {
            chunk_size: 1,
            job_limit: 1,
            sleep_int: 1,
            dir: "/tmp",
            no_del: false,
            template: template.to_owned(),
            array_size: 0,
        }
    }

    macro_rules! make_tests {
        ($($name:ident, $queue:expr => $program:expr$(,)*)*) => {
            $(
            #[test]
            fn $name() {
                let tmp = tempfile::NamedTempFile::new().unwrap();
                Queue::write_submit_script(
                    $queue,
                    &$program,
                    &["pts/opt0", "pts/opt1", "pts/opt2", "pts/opt3"]
                    .map(str::to_owned),
                    tmp.path().to_str().unwrap(),
                );
                let got = std::fs::read_to_string(tmp).unwrap();
                let got: Vec<&str> = got
                    .lines()
                    .filter(|l| {
                        !(l.starts_with("#PBS -N")
                            || l.starts_with("#PBS -o"))
                    })
                    .collect();
                let got = got.join("\n");
                assert_snapshot!(got);
            }
            )*
        }
    }

    make_tests! {
        mopac_pbs, &pbs(templates::PBS_MOPAC) => Mopac,
        molpro_pbs, &pbs(templates::PBS_MOLPRO) => Molpro,
        cfour_pbs, &pbs(templates::PBS_CFOUR) => Cfour,
        dftb_pbs, &pbs(templates::PBS_DFTBPLUS) => DFTBPlus,
        orca_pbs, &pbs(templates::PBS_ORCA) => Orca,
        psi4_pbs, &pbs(templates::PBS_PSI4) => Psi4::default(),
        psi4_gpu_pbs, &pbs(templates::PBS_PSI4_GPU) => Psi4 { gpu: true },
    }

    /// two array tasks of two jobs each, written to a fixed path so the
    /// snapshot is stable
    #[test]
    fn mopac_pbs_array() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("array0.pbs");
        let tasks = vec![
            vec!["pts/job.0".to_owned(), "pts/job.1".to_owned()],
            vec!["pts/job.2".to_owned(), "pts/job.3".to_owned()],
        ];
        Queue::write_array_script(
            &pbs(templates::PBS_MOPAC),
            &Mopac,
            &tasks,
            file.to_str().unwrap(),
        );
        let got = std::fs::read_to_string(&file)
            .unwrap()
            .replace(dir.path().to_str().unwrap(), "[dir]");
        assert_snapshot!(got);
    }

    #[test]
    fn qstat_output() {
        let out = "
maple:
                                                            Req'd  Req'd   Elap
Job ID          Username Queue    Jobname    SessID NDS TSK Memory Time  S Time
--------------- -------- -------- ---------- ------ --- --- ------ ----- - -----
7829196.maple   r3750    workq    semp-doub*  17971   1  16   32gb 240:0 R 00:15
7829400[].maple r3750    workq    main0.pbs     --    1   1    2gb 240:0 Q   --
";
        let got = parse_qstat(out);
        let want: HashSet<String> =
            ["7829196", "7829400"].map(str::to_owned).into();
        assert_eq!(got, want);
        assert!(parse_qstat("").is_empty());
    }

    #[test]
    fn base_job_ids() {
        use crate::queue::base_job_id;
        assert_eq!(base_job_id("819446.maple"), "819446");
        assert_eq!(base_job_id("12345[].maple"), "12345");
        assert_eq!(base_job_id("12345_7"), "12345");
        assert_eq!(base_job_id("12345_[8-100]"), "12345");
        assert_eq!(base_job_id("local"), "local");
    }
}
