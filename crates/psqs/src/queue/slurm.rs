use std::{collections::HashSet, process::Command, time::Duration};

use crate::{
    program::Program,
    queue::{Queue, base_job_id},
};

/// Slurm is a type for holding the information for submitting a slurm job.
/// `filename` is the name of the Slurm submission script
#[derive(Debug)]
pub struct Slurm {
    chunk_size: usize,
    job_limit: usize,
    sleep_int: usize,
    dir: &'static str,
    no_del: bool,
    pub(crate) template: String,
    array_size: usize,
    /// the commands for submitting and checking on jobs. Always `sbatch`,
    /// `squeue` and `sacct` outside of tests.
    sbatch: String,
    squeue: String,
    sacct: String,
}

impl Slurm {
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
            sbatch: "sbatch".to_owned(),
            squeue: "squeue".to_owned(),
            sacct: "sacct".to_owned(),
        }
    }

    /// Submit `n` chunks at a time as one job array (0 or 1 turns arrays
    /// off). Slurm's default MaxArraySize allows at most 1001 tasks.
    pub fn with_array_size(mut self, n: usize) -> Self {
        self.array_size = n;
        self
    }

    /// Run `squeue` for this user's jobs, retrying a few times, since squeue
    /// fails now and then when the controller is busy. None if it never
    /// succeeds.
    fn run_squeue(&self) -> Option<String> {
        let user = current_user();
        let mut wait = 1;
        for attempt in 1..=STATUS_ATTEMPTS {
            let out = Command::new(&self.squeue)
                .args(["--user", &user])
                .args(["--format", "%.18i %.2t"])
                .arg("--noheader")
                .output();
            match out {
                Ok(out) if out.status.success() => {
                    return Some(String::from_utf8_lossy(&out.stdout).into());
                }
                Ok(out) => log::warn!(
                    "{} failed (attempt {attempt}/{STATUS_ATTEMPTS}): {}",
                    self.squeue,
                    String::from_utf8_lossy(&out.stderr).trim()
                ),
                Err(e) => log::warn!(
                    "failed to run {} (attempt {attempt}/{STATUS_ATTEMPTS}): \
                     {e}",
                    self.squeue
                ),
            }
            if attempt < STATUS_ATTEMPTS {
                std::thread::sleep(Duration::from_secs(wait));
                wait *= 2;
            }
        }
        None
    }

    /// Why Slurm says job `job_id` ended, from `sacct`, if it ended in a way
    /// that explains missing output (out of memory, time limit, node failure,
    /// ...). None if it did not, or if job accounting is not available.
    fn sacct_failure(&self, job_id: &str) -> Option<String> {
        let out = Command::new(&self.sacct)
            .args(["-j", job_id])
            .args(["-X", "-n", "-P"])
            .args(["-o", "JobID,State,ExitCode"])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        describe_sacct(&String::from_utf8_lossy(&out.stdout))
    }
}

/// how many times to try squeue before giving up for this check
const STATUS_ATTEMPTS: u64 = 4;

/// The user whose jobs to list: $USER, $LOGNAME or `id -un`
fn current_user() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .ok()
        .filter(|u| !u.is_empty())
        .or_else(|| {
            Command::new("id")
                .arg("-un")
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        })
        .expect("couldn't find the user name in $USER, $LOGNAME or `id -un`")
}

/// The jobs in `squeue --format "%.18i %.2t" --noheader` output, which looks
/// like
///
/// ```text
/// 30627992  R
/// 30627993_[4-9] PD
/// ```
///
/// where the first field is the JobID, and the second field is its state.
/// Jobs that are completing (CG) are left out, to combat the stuck
/// completing bug. Lines that do not look like this are skipped with a
/// warning instead of stopping pbqff.
pub(crate) fn parse_squeue(out: &str) -> HashSet<String> {
    let mut ret = HashSet::new();
    for line in out.lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        let [job_id, state] = fields.as_slice() else {
            if !line.trim().is_empty() {
                log::warn!(
                    "skipping unexpected line in squeue output: `{line}`"
                );
            }
            continue;
        };
        if *state != "CG" {
            // array tasks show up as 12345_7 or 12345_[8-100]; every job in
            // an array is tracked by the array's ID
            ret.insert(base_job_id(job_id));
        }
    }
    ret
}

/// Describe the first job in `sacct -X -n -P -o JobID,State,ExitCode`
/// output that ended in a way that explains missing output, with what to do
/// about it.
pub(crate) fn describe_sacct(out: &str) -> Option<String> {
    for line in out.lines() {
        let fields: Vec<_> = line.trim().split('|').collect();
        let [id, state, code, ..] = fields.as_slice() else {
            continue;
        };
        // "CANCELLED by 1234"
        let kind = state.split_whitespace().next().unwrap_or(state);
        let hint = match kind {
            "OUT_OF_MEMORY" => {
                "it used more memory than it asked for; raise --mem in the \
                 queue_template"
            }
            "TIMEOUT" => {
                "it ran out of time; raise --time in the queue_template or \
                 lower chunk_size"
            }
            "NODE_FAIL" | "BOOT_FAIL" => "its node failed",
            "CANCELLED" => "it was cancelled",
            "PREEMPTED" => "it was preempted by another job",
            "DEADLINE" => "it reached its deadline",
            "FAILED" => "the job script exited with an error",
            _ => continue,
        };
        return Some(format!(
            "Slurm job {id} ended {state} (exit code {code}): {hint}"
        ));
    }
    None
}

impl Queue for Slurm {
    fn script_ext(&self) -> &'static str {
        "slurm"
    }

    fn template(&self) -> &str {
        &self.template
    }

    fn submit_command(&self) -> &str {
        &self.sbatch
    }

    /// Molpro 2022 needs its jobs to run in the directory of the submission
    /// script, as on PBS. Slurm starts a job in the directory it was
    /// submitted from, so those scripts are submitted from there.
    fn run_in_script_dir(&self, program: &dyn Program) -> bool {
        program.submit_from_script_dir()
    }

    fn array_size(&self) -> usize {
        self.array_size
    }

    fn array_directive(&self, ntasks: usize) -> Option<String> {
        Some(format!("#SBATCH --array=0-{}", ntasks - 1))
    }

    fn array_index_var(&self) -> &'static str {
        "SLURM_ARRAY_TASK_ID"
    }

    fn array_output_suffix(&self) -> &'static str {
        "_%a.out"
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

    /// Run `squeue -u $USER --format "%.18i %.2t" --noheader` and return the
    /// output, or nothing if squeue keeps failing.
    ///
    /// See <https://man.archlinux.org/man/squeue.1.en> for other format
    /// options.
    fn stat_cmd(&self) -> String {
        self.run_squeue().unwrap_or_default()
    }

    fn status(&self) -> HashSet<String> {
        parse_squeue(&self.stat_cmd())
    }

    fn poll_status(&self) -> Option<HashSet<String>> {
        self.run_squeue().map(|out| parse_squeue(&out))
    }

    fn job_failure(&self, job_id: &str) -> Option<String> {
        self.sacct_failure(job_id)
    }

    fn no_del(&self) -> bool {
        self.no_del
    }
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

    fn slurm(template: &str) -> Slurm {
        Slurm {
            chunk_size: 1,
            job_limit: 1,
            sleep_int: 1,
            dir: "/tmp",
            no_del: false,
            template: template.to_owned(),
            array_size: 0,
            sbatch: "sbatch".to_owned(),
            squeue: "squeue".to_owned(),
            sacct: "sacct".to_owned(),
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
                    &["opt0", "opt1", "opt2", "opt3"].map(str::to_owned),
                    tmp.path().to_str().unwrap(),
                );
                let got = std::fs::read_to_string(tmp).unwrap();
                let got: Vec<&str> = got
                    .lines()
                    .filter(|l| {
                        !(l.starts_with("#SBATCH --job-name")
                            || l.starts_with("#SBATCH -o"))
                    })
                    .collect();
                let got = got.join("\n");
                assert_snapshot!(got);
            }
            )*
        }
    }

    make_tests! {
        mopac_slurm, &slurm(templates::SLURM_MOPAC) => Mopac,
        molpro_slurm, &slurm(templates::SLURM_MOLPRO) => Molpro,
        cfour_slurm, &slurm(templates::SLURM_CFOUR) => Cfour,
        dftb_slurm, &slurm(templates::SLURM_DFTBPLUS) => DFTBPlus,
        orca_slurm, &slurm(templates::SLURM_ORCA) => Orca,
        psi4_slurm, &slurm(templates::SLURM_PSI4) => Psi4::default(),
        psi4_gpu_slurm, &slurm(templates::SLURM_PSI4_GPU) => Psi4 { gpu: true },
    }

    /// two array tasks of two jobs each, written to a fixed path so the
    /// snapshot is stable
    #[test]
    fn mopac_slurm_array() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("array0.slurm");
        let tasks = vec![
            vec!["pts/job.0".to_owned(), "pts/job.1".to_owned()],
            vec!["pts/job.2".to_owned(), "pts/job.3".to_owned()],
        ];
        Queue::write_array_script(
            &slurm(templates::SLURM_MOPAC),
            &Mopac,
            &tasks,
            file.to_str().unwrap(),
        );
        let got = std::fs::read_to_string(&file)
            .unwrap()
            .replace(dir.path().to_str().unwrap(), "[dir]");
        assert_snapshot!(got);
    }

    /// a Slurm whose sbatch, squeue and sacct are the shell scripts given,
    /// written to `dir`
    fn fake(
        dir: &std::path::Path,
        sbatch: &str,
        squeue: &str,
        sacct: &str,
    ) -> Slurm {
        use std::os::unix::fs::PermissionsExt;
        let mut s = slurm(templates::SLURM_MOLPRO);
        for (name, body, field) in [
            ("sbatch", sbatch, &mut s.sbatch),
            ("squeue", squeue, &mut s.squeue),
            ("sacct", sacct, &mut s.sacct),
        ] {
            let path = dir.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(
                &path,
                std::fs::Permissions::from_mode(0o755),
            )
            .unwrap();
            *field = path.to_str().unwrap().to_owned();
        }
        s
    }

    #[test]
    fn squeue_output() {
        let out = "  30627992  R
  30627993 PD
  30627994 CG
30627995_[4-9] PD
  30627996_3  R

squeue: error: something odd
";
        let got = parse_squeue(out);
        let want: HashSet<String> =
            ["30627992", "30627993", "30627995", "30627996"]
                .map(str::to_owned)
                .into();
        assert_eq!(got, want);
        assert!(parse_squeue("").is_empty());
    }

    /// a failing squeue is retried, and if it keeps failing the status is
    /// unknown rather than "no jobs"
    #[test]
    fn failing_squeue() {
        let dir = tempfile::tempdir().unwrap();
        let ok = fake(dir.path(), "", "echo '  123  R'", "");
        assert_eq!(ok.poll_status(), Some(HashSet::from(["123".to_owned()])));

        // fails twice, then works
        let count = dir.path().join("count");
        let flaky = fake(
            dir.path(),
            "",
            &format!(
                "n=$(cat {c} 2>/dev/null || echo 0); n=$((n+1)); echo $n > {c}
if [ $n -le 2 ]; then echo busy >&2; exit 1; fi
echo '  123  R'",
                c = count.display()
            ),
            "",
        );
        assert_eq!(
            flaky.poll_status(),
            Some(HashSet::from(["123".to_owned()]))
        );

        let broken = fake(dir.path(), "", "echo busy >&2; exit 1", "");
        assert_eq!(broken.poll_status(), None);
    }

    #[test]
    fn sacct_output() {
        let oom = describe_sacct("123|OUT_OF_MEMORY|0:125\n").unwrap();
        assert!(oom.contains("OUT_OF_MEMORY"), "{oom}");
        assert!(oom.contains("--mem"), "{oom}");
        let timeout =
            describe_sacct("123_0|COMPLETED|0:0\n123_1|TIMEOUT|0:0\n").unwrap();
        assert!(
            timeout.starts_with("Slurm job 123_1 ended TIMEOUT"),
            "{timeout}"
        );
        let cancelled = describe_sacct("123|CANCELLED by 1001|0:15").unwrap();
        assert!(cancelled.contains("cancelled"), "{cancelled}");
        assert_eq!(describe_sacct("123|COMPLETED|0:0\n"), None);
        assert_eq!(describe_sacct("123|RUNNING|0:0\n"), None);
        assert_eq!(describe_sacct(""), None);
    }

    #[test]
    fn job_failure_from_sacct() {
        let dir = tempfile::tempdir().unwrap();
        let s = fake(dir.path(), "", "", "echo \"$2|OUT_OF_MEMORY|0:125\"");
        let got = s.job_failure("4567").unwrap();
        assert!(
            got.starts_with("Slurm job 4567 ended OUT_OF_MEMORY"),
            "{got}"
        );
        let no_sacct = fake(dir.path(), "", "", "exit 1");
        assert_eq!(no_sacct.job_failure("4567"), None);
    }

    /// Molpro jobs run in the directory of their script, as on PBS: the
    /// script is submitted from there and refers to its files, including
    /// `{{.filename}}.out`, by their base names
    #[test]
    fn molpro_runs_in_script_dir() {
        let dir = tempfile::tempdir().unwrap();
        let pts = dir.path().join("pts");
        std::fs::create_dir(&pts).unwrap();
        let log = dir.path().join("log");
        let mut s = fake(
            dir.path(),
            &format!(
                "echo \"$(pwd) $*\" > {}; echo 'Submitted batch job 42'",
                log.display()
            ),
            "",
            "",
        );
        s.template = "#!/bin/bash
#SBATCH --job-name={{.basename}}
#SBATCH -o {{.filename}}.out
"
        .to_owned();
        let script = pts.join("main0.slurm");
        let script = script.to_str().unwrap();
        let infiles = [pts.join("job.0").to_str().unwrap().to_owned()];
        Queue::write_submit_script(&s, &Molpro, &infiles, script);
        let got = std::fs::read_to_string(script).unwrap();
        assert_eq!(
            got,
            "#!/bin/bash
#SBATCH --job-name=main0.slurm
#SBATCH -o main0.slurm.out
$MOLPRO_CMD job.0.inp
"
        );
        assert_eq!(Queue::submit(&s, &Molpro, script), "42");
        let submitted = std::fs::read_to_string(&log).unwrap();
        let pts = pts.canonicalize().unwrap();
        assert_eq!(submitted.trim(), format!("{} main0.slurm", pts.display()));

        // other programs run where pbqff runs, with the paths as given
        let mut m = slurm(templates::SLURM_MOPAC);
        m.template = s.template.clone();
        Queue::write_submit_script(&m, &Mopac, &infiles, script);
        let got = std::fs::read_to_string(script).unwrap();
        assert!(got.contains(&format!("-o {script}.out")), "{got}");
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
