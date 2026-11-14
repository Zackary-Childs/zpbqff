use std::{
    cell::LazyCell,
    collections::{HashMap, HashSet},
    fmt::Debug,
    path::Path,
    process::Command,
    str,
    time::Duration,
};

use crate::{
    NO_RESUB,
    geom::Geom,
    program::{Procedure, Program, ProgramError},
};
use crate::{
    program::{Job, ProgramResult},
    time,
};

pub mod local;
pub mod pbs;
pub mod slurm;
pub mod templates;
use drain::*;
mod drain;

pub use drain::Check;

/// Reduce a scheduler job ID to its numeric part, so the IDs returned by
/// `sbatch`/`qsub` match the ones listed by `squeue`/`qstat` for plain jobs
/// (`819446.maple`), Slurm array tasks (`12345_7`, `12345_[8-100]`) and PBS
/// arrays (`12345[].maple`). An ID with no leading digits is returned as is.
pub fn base_job_id(id: &str) -> String {
    let digits: String =
        id.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        id.to_owned()
    } else {
        digits
    }
}

#[derive(PartialEq, Eq, Debug)]
pub struct Resubmit {
    pub inp_file: String,
    pub pbs_file: String,
    pub job_id: String,
}

/// A queue backend that writes, submits, and monitors calculation jobs.
///
/// Program-specific input, output, and launch behavior lives in [`Program`],
/// so adding a program does not require another implementation for every
/// queue.
pub trait Queue: Sync + Debug {
    /// The extension to append to submission scripts for this queue.
    fn script_ext(&self) -> &'static str;

    fn dir(&self) -> &str;

    fn submit_command(&self) -> &str;

    fn chunk_size(&self) -> usize;

    fn job_limit(&self) -> usize;

    fn sleep_int(&self) -> usize;

    /// The command to check the status of jobs in the queue.
    fn stat_cmd(&self) -> String;

    /// Return the jobs found in the queue based on [`Self::stat_cmd`].
    fn status(&self) -> HashSet<String>;

    /// Like [`Self::status`], but None if the queue could not be checked
    /// this time (the status command failed), so that the jobs are not taken
    /// for finished just because the scheduler was busy.
    fn poll_status(&self) -> Option<HashSet<String>> {
        Some(self.status())
    }

    /// Why the scheduler says job `job_id` ended, if it ended in a way that
    /// explains missing output (out of memory, time limit, node failure,
    /// ...), for the messages about resubmitted and failed jobs.
    fn job_failure(&self, _job_id: &str) -> Option<String> {
        None
    }

    /// Whether the jobs of `program` have to run in the directory of their
    /// submission script. Their scripts are then submitted from that
    /// directory, and refer to it and to the input files by their base
    /// names. See [`Program::submit_from_script_dir`].
    fn run_in_script_dir(&self, _program: &dyn Program) -> bool {
        false
    }

    /// Return `true` if all output files should be preserved.
    fn no_del(&self) -> bool;

    /// The submission-script template selected during configuration.
    fn template(&self) -> &str;

    /// The number of chunks to submit together as one job array. 0 or 1
    /// means no arrays: every chunk is its own job.
    fn array_size(&self) -> usize {
        0
    }

    /// The header line that turns a submission script into an array of
    /// `ntasks` tasks numbered from 0, or `None` if this queue has no arrays.
    fn array_directive(&self, _ntasks: usize) -> Option<String> {
        None
    }

    /// The environment variable holding the array task index.
    fn array_index_var(&self) -> &'static str {
        ""
    }

    /// What replaces `.out` in the template's output-file name for an array,
    /// so each task gets its own scheduler output file.
    fn array_output_suffix(&self) -> &'static str {
        ".out"
    }

    /// Submit `filename` to the queue and return the job ID.
    fn submit(&self, program: &dyn Program, filename: &str) -> String {
        const MAX_ATTEMPTS: u64 = 10;
        let mut cmd = Command::new(self.submit_command());
        if self.run_in_script_dir(program) {
            let path = Path::new(filename);
            cmd.arg(path.file_name().unwrap());
            if let Some(dir) =
                path.parent().filter(|d| !d.as_os_str().is_empty())
            {
                cmd.current_dir(dir);
            }
        } else {
            cmd.arg(filename);
        }
        let mut wait = 1;
        for attempt in 1..=MAX_ATTEMPTS {
            match cmd.output() {
                Ok(s) if s.status.success() => {
                    let raw =
                        str::from_utf8(&s.stdout).unwrap().trim().to_string();
                    return base_job_id(
                        raw.split_whitespace().last().unwrap_or(""),
                    );
                }
                Ok(s) => {
                    eprintln!(
                        "failed to submit {filename} (attempt {attempt}/{MAX_ATTEMPTS}): {}",
                        String::from_utf8_lossy(&s.stderr).trim()
                    );
                    if *NO_RESUB {
                        std::process::exit(1);
                    }
                }
                Err(e) => {
                    panic!("failed to run '{}': {e:?}", self.submit_command())
                }
            };

            std::thread::sleep(Duration::from_secs(wait));
            wait = (wait * 2).min(60);
        }

        eprintln!(
            "giving up on submitting {filename} after {MAX_ATTEMPTS} failed submissions; \
        check the queue template and that '{}' works here",
            self.submit_command()
        );
        std::process::exit(1);
    }

    fn write_submit_script(
        &self,
        program: &dyn Program,
        infiles: &[String],
        filename: &str,
    ) {
        use std::fmt::Write;
        let path = Path::new(filename);
        let basename = path.file_name().unwrap();
        let mut body = self
            .template()
            .to_owned()
            .replace("{{.basename}}", basename.to_str().unwrap())
            .replace("{{.filename}}", &self.script_name(program, filename));
        for f in infiles {
            let f = self.program_filename(program, f);
            writeln!(body, "{}", program.command(&f)).unwrap();
        }
        if std::fs::write(filename, body).is_err() {
            panic!("write_submit_script: failed to create {filename}");
        };
    }

    /// Adjust the input filename used inside a submission script: its base
    /// name if the job runs in the script's directory (see
    /// [`Self::run_in_script_dir`]).
    fn program_filename(
        &self,
        program: &dyn Program,
        filename: &str,
    ) -> String {
        if self.run_in_script_dir(program) {
            Path::new(filename)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        } else {
            filename.to_owned()
        }
    }

    /// The name of the submission script `filename` as seen by the job
    /// itself, which `{{.filename}}` in the template becomes: the base name if
    /// the job runs in the script's directory, so that an output file such as
    /// `{{.filename}}.out` ends up next to the script either way.
    fn script_name(&self, program: &dyn Program, filename: &str) -> String {
        self.program_filename(program, filename)
    }

    /// take a name of a Program input file with the extension attached, replace
    /// the extension (ext) with _redo.ext and write _redo.SCRIPT_EXT, then
    /// submit the redo script
    fn resubmit(&self, program: &dyn Program, path: &Path) -> Resubmit {
        let dir = path.parent().unwrap().to_str().unwrap();
        let base = path.file_stem().unwrap().to_str().unwrap();
        {
            let ext = path.extension().unwrap().to_str().unwrap();
            let inp_file = format!("{dir}/{base}_redo.{ext}");
            if let Err(e) = std::fs::copy(path, &inp_file) {
                panic!("failed to copy {path:?} to {inp_file} with `{e}`")
            }
        }
        // nothing but the copy needs the name with extension
        let inp_name = format!("{dir}/{base}_redo");
        let pbs_file = format!("{}/{}_redo.{}", dir, base, self.script_ext());
        self.write_submit_script(
            program,
            std::slice::from_ref(&inp_name),
            &pbs_file,
        );
        let job_id = self.submit(program, &pbs_file);
        Resubmit {
            inp_file: inp_name,
            pbs_file,
            job_id,
        }
    }

    /// Build a chunk of jobs by writing the Program input file and the
    /// corresponding submission script and then submitting the script. returns
    /// the total durations spent writing input files, writing the submit
    /// script, and submitting the script
    fn build_chunk(
        &self,
        program: &dyn Program,
        dir: &str,
        jobs: &mut [Job],
        chunk_num: usize,
        proc: Procedure,
    ) -> (HashMap<String, usize>, Duration, Duration, Duration) {
        self.build_chunk_inner(program, dir, "main", chunk_num, jobs, proc)
    }

    /// Write a job-array submission script to `filename`. `tasks[i]` holds
    /// the input files run by array task `i`. The scheduler header comes from
    /// the template, with the array directive added and the output file made
    /// per-task; the rest of the template runs in every task before a `case`
    /// on the task index picks that task's commands.
    fn write_array_script(
        &self,
        program: &dyn Program,
        tasks: &[Vec<String>],
        filename: &str,
    ) {
        use std::fmt::Write;
        let path = Path::new(filename);
        let basename = path.file_name().unwrap().to_str().unwrap();
        let script_name = self.script_name(program, filename);
        let suffix = self.array_output_suffix();
        let body = self
            .template()
            .replace("{{.basename}}.out", &format!("{basename}{suffix}"))
            .replace("{{.filename}}.out", &format!("{script_name}{suffix}"))
            .replace("{{.basename}}", basename)
            .replace("{{.filename}}", &script_name);
        let directive = self
            .array_directive(tasks.len())
            .expect("write_array_script called on a queue without arrays");
        let mut lines: Vec<String> = body.lines().map(str::to_owned).collect();
        // put the directive after the last scheduler line in the header, or
        // right after the shebang if there are none
        let header_len = lines
            .iter()
            .take_while(|l| l.trim().is_empty() || l.starts_with('#'))
            .count();
        let at = lines[..header_len]
            .iter()
            .rposition(|l| l.starts_with("#SBATCH") || l.starts_with("#PBS"))
            .map(|i| i + 1)
            .unwrap_or(usize::from(
                lines.first().is_some_and(|l| l.starts_with("#!")),
            ));
        lines.insert(at, directive);
        let mut body = lines.join("\n");
        writeln!(body).unwrap();
        writeln!(body, "case \"${}\" in", self.array_index_var()).unwrap();
        for (i, files) in tasks.iter().enumerate() {
            writeln!(body, "{i})").unwrap();
            for f in files {
                let f = self.program_filename(program, f);
                writeln!(body, "{}", program.command(&f)).unwrap();
            }
            writeln!(body, ";;").unwrap();
        }
        writeln!(body, "esac").unwrap();
        if std::fs::write(filename, body).is_err() {
            panic!("write_array_script: failed to create {filename}");
        };
    }

    /// Like [`Queue::build_chunk`], but submit all of `chunks` as a single job
    /// array, one task per chunk. The array script is named after the first
    /// chunk's number.
    fn build_array(
        &self,
        program: &dyn Program,
        dir: &str,
        chunks: &mut [(usize, &mut [Job])],
        proc: Procedure,
    ) -> (HashMap<String, usize>, Duration, Duration, Duration) {
        let mut input = Duration::default();
        let mut script = Duration::default();
        let mut submit = Duration::default();
        let first = chunks[0].0;
        let queue_file =
            format!("{}/array{}.{}", dir, first, self.script_ext());
        let mut njobs = 0;
        let mut tasks = Vec::with_capacity(chunks.len());
        for (_, jobs) in chunks.iter_mut() {
            let mut files = Vec::with_capacity(jobs.len());
            for job in jobs.iter_mut() {
                time!(e, {
                    program.write_input(job, proc);
                });
                input += e;
                job.pbs_file = queue_file.clone();
                files.push(job.filename.clone());
                njobs += 1;
            }
            tasks.push(files);
        }
        time!(e, {
            self.write_array_script(program, &tasks, &queue_file);
        });
        script += e;
        let job_id;
        time!(e, {
            job_id = self.submit(program, &queue_file);
        });
        submit += e;
        for (_, jobs) in chunks.iter_mut() {
            for job in jobs.iter_mut() {
                job.job_id = job_id.clone();
            }
        }
        let mut slurm_jobs = HashMap::new();
        slurm_jobs.insert(queue_file, njobs);
        (slurm_jobs, input, script, submit)
    }

    fn build_chunk_inner(
        &self,
        program: &dyn Program,
        dir: &str,
        base: &str,
        chunk_num: usize,
        jobs: &mut [Job],
        proc: Procedure,
    ) -> (HashMap<String, usize>, Duration, Duration, Duration) {
        let mut input = Duration::default();
        let mut script = Duration::default();
        let mut submit = Duration::default();
        let queue_file =
            format!("{}/{base}{}.{}", dir, chunk_num, self.script_ext());
        let jl = jobs.len();
        let mut slurm_jobs = HashMap::new();
        let filenames: Vec<_> = jobs
            .iter_mut()
            .map(|job| {
                time!(e, {
                    program.write_input(job, proc);
                });
                input += e;
                job.pbs_file = queue_file.to_string();
                job.filename.clone()
            })
            .collect();
        slurm_jobs.insert(queue_file.clone(), jl);
        time!(e, {
            self.write_submit_script(program, &filenames, &queue_file);
        });
        script += e;
        // run jobs
        let job_id;
        time!(e, {
            job_id = self.submit(program, &queue_file);
        });
        submit += e;
        for job in jobs {
            job.job_id = job_id.clone();
        }
        (slurm_jobs, input, script, submit)
    }

    fn drain_err_case(
        &self,
        program: &dyn Program,
        e: ProgramError,
        qstat: &mut HashSet<String>,
        slurm_jobs: &mut HashMap<String, usize>,
        job: &mut Job,
    ) {
        let no_resub = LazyCell::new(|| std::env::var("SEMP_RESUB").is_ok());
        // just overwrite the existing job with the resubmitted
        // version
        if !qstat.contains(&job.job_id) {
            let time = job.modtime(program.outfile(job));
            if time > job.modtime {
                // file has been updated since we last looked at it, so need to
                // look again
                job.modtime = time;
                return;
            }
            eprintln!(
                "resubmitting {} (id={}) for {:?}",
                job.filename, job.job_id, e
            );
            if *no_resub {
                eprintln!(
                    "resubmission disabled by SEMP_RESUB environment variable, exiting"
                );
                std::process::exit(1);
            }
            let resub = format!("{}.{}", job.filename, program.extension());
            let Resubmit {
                inp_file,
                pbs_file,
                job_id,
            } = self.resubmit(program, Path::new(&resub));
            job.filename = inp_file;
            job.pbs_file = pbs_file.clone();
            slurm_jobs.insert(pbs_file, 1);
            qstat.insert(job_id.clone());
            job.job_id = job_id;
        }
    }

    /// optimize is a copy of drain for optimizing jobs
    fn optimize(
        &self,
        program: &dyn Program,
        dir: &str,
        jobs: Vec<Job>,
        dst: &mut [Geom],
    ) -> Result<f64, Vec<usize>> {
        Opt.drain(program, dir, self, jobs, dst, Check::None)
    }

    /// resume draining from the checkpoint file in `checkpoint`
    fn resume(
        &self,
        program: &dyn Program,
        dir: &str,
        checkpoint: &str,
        dst: &mut [f64],
        check: Check,
    ) -> Result<f64, Vec<usize>> {
        let jobs = Single::load_checkpoint(checkpoint, dst);
        eprintln!(
            "resuming from checkpoint in '{checkpoint}' with {} jobs remaining",
            jobs.len()
        );
        self.drain(program, dir, jobs, dst, check)
    }

    /// run the single-point energy calculations in `jobs`, storing the results
    /// in `dst`. if `check_int` > 0, write checkpoint files at that interval
    fn drain(
        &self,
        program: &dyn Program,
        dir: &str,
        jobs: Vec<Job>,
        dst: &mut [f64],
        check: Check,
    ) -> Result<f64, Vec<usize>> {
        Single.drain(program, dir, self, jobs, dst, check)
    }

    fn energize(
        &self,
        program: &dyn Program,
        dir: &str,
        jobs: Vec<Job>,
        dst: &mut [ProgramResult],
    ) -> Result<f64, Vec<usize>> {
        Both.drain(program, dir, self, jobs, dst, Check::None)
    }
}

#[cfg(test)]
mod tests {
    use super::{Queue, local::Local};

    #[test]
    fn queue_is_object_safe() {
        let _: &dyn Queue = &Local::default();
    }
}
