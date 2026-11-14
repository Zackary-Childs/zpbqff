use core::time;
use std::{
    borrow::BorrowMut,
    collections::{HashMap, HashSet},
    iter::{Enumerate, Fuse, Peekable},
    path::Path,
    slice::ChunksMut,
    thread,
};

use crate::{
    NO_RESUB,
    geom::Geom,
    program::{Job, Procedure, Program, ProgramResult},
    queue::drain::{dump::Dump, resub::ResubOutput},
};

use super::Queue;

/// time the duration of `$body` and store the resulting Duration in `$elapsed`
#[macro_export]
macro_rules! time {
    ($elapsed:ident, $body:block) => {
        let now = std::time::Instant::now();
        $body;
        let $elapsed = now.elapsed();
    };
}

mod dump;
mod resub;
mod timer;

use libc::{RUSAGE_SELF, timeval};
use resub::Resub;
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

pub enum Check {
    Some { check_int: usize, check_dir: String },
    None,
}

pub(crate) trait Drain {
    type Item;

    fn procedure(&self) -> Procedure;

    /// Whether to keep the files of finished jobs instead of deleting them.
    /// Optimizations keep theirs, which are few and worth reading (an ORCA
    /// `Opt Freq` job, for example, holds the harmonic frequencies at the
    /// optimized geometry).
    fn keep_files(&self) -> bool {
        false
    }

    fn set_result(
        &self,
        dst: &mut [Self::Item],
        job: &mut Job,
        res: ProgramResult,
    );

    /// on success, return the total job time, as returned by `P::read_output`.
    /// on failure, return a vector of failed job indices
    fn drain<Q>(
        &self,
        program: &dyn Program,
        dir: &str,
        queue: &Q,
        mut jobs: Vec<Job>,
        dst: &mut [Self::Item],
        check: Check,
    ) -> Result<f64, Vec<usize>>
    where
        Self: Sync,
        Q: Queue + ?Sized,
        <Self as Drain>::Item: Clone + Serialize,
    {
        // total time for the jobs to run as returned from Program::read_output
        let mut job_time = 0.0;

        let mut cur_jobs = Vec::new();
        let mut slurm_jobs = HashMap::new();
        let mut remaining = jobs.len();

        let job_limit = queue.job_limit();

        let mut out_of_jobs = false;

        let dump = Dump::new(queue.no_del());
        let mut time = timer::Timer::default();

        let mut qstat = HashSet::<String>::new();
        // this is a bit sad, but I need the original jobs for checkpoints and I
        // can't get an immutable reference to them while chunks is holding a
        // mutable reference. also can't use a Cow because the chunks_mut call
        // would clone immediately anyway. I wanted something like Cow because I
        // only need this clone if check_int is nonzero. I also can't figure out
        // how to clone chunks itself when writing the checkpoint. that would
        // really be the ideal solution, but it seems I can only consume the
        // iterator. another option would be to consume the iterator and rebuild
        // it when writing the checkpoints
        let jobs_init = if let Check::Some { .. } = check {
            jobs.clone()
        } else {
            Vec::new()
        };
        let total_jobs = jobs.len();
        // for fast jobs, it may be necessary to stop and clean up even if
        // finished != 0. this is used to signal that case
        let mut cleanup_intervals =
            (0..total_jobs).step_by(job_limit).peekable();

        let mut chunks = jobs
            .chunks_mut(queue.chunk_size())
            .enumerate()
            .fuse()
            .peekable();
        // the index of the last chunk consumed. used for writing remaining jobs
        // to checkpoints. None initially and then Some(chunk_num)
        let mut last_chunk = None;
        let mut to_remove = Vec::new();
        let mut resub = Resub::new(program, queue, dir, self.procedure());
        let mut failed_jobs = HashSet::new();
        let mut iter = 0;
        const MAX_RETRIES: usize = 5;
        let mut retries = HashMap::new();
        // how many times each job has been resubmitted because its output
        // never appeared, keyed by the job's original filename (resubmitted
        // jobs get `_redo` appended to their filename each time). without
        // this cap, a job that dies before writing any output (bad template,
        // missing program, node failure) is resubmitted forever
        let max_resubs = max_resubmissions();
        let mut resub_counts: HashMap<String, usize> = HashMap::new();
        // why the scheduler says a job ended, looked up once per job ID for
        // the messages about missing output
        let mut job_failures: HashMap<String, Option<String>> = HashMap::new();
        loop {
            let loop_time = std::time::Instant::now();
            if chunks.peek().is_none() {
                out_of_jobs = true;
            }
            if !out_of_jobs {
                let n = self.receive_jobs(
                    program,
                    &mut chunks,
                    job_limit,
                    &mut cur_jobs,
                    queue,
                    dir,
                    &mut slurm_jobs,
                    &mut time,
                    &mut qstat,
                    &mut last_chunk,
                );
                log::trace!("received {n} chunks of jobs");
            }

            // collect output
            let mut finished = 0;
            to_remove.clear();
            let now = std::time::Instant::now();
            let outfiles: Vec<_> =
                cur_jobs.iter().map(|job| job.filename.clone()).collect();
            use rayon::prelude::*;
            let results: Vec<_> = outfiles
                .par_iter()
                .map(|out| program.read_output(out))
                .collect();
            time.reading += now.elapsed();
            for (i, (job, res)) in cur_jobs.iter_mut().zip(results).enumerate()
            {
                match res {
                    Ok(res) => {
                        let name = job.filename.clone();
                        if failed_jobs.remove(&name) {
                            log::info!("removed {name} from failed_jobs");
                        }
                        to_remove.push(i);
                        job_time += res.time;
                        self.set_result(dst, job, res);
                        if !self.keep_files() {
                            for f in program.associated_files(job) {
                                dump.send(f);
                            }
                        }
                        finished += 1;
                        remaining -= 1;
                        let job_name = job.pbs_file.as_str();
                        // count down the jobs left in this submit script.
                        // (this used to decrement a copy, so scripts holding
                        // more than one job were never cleaned up)
                        let count = match slurm_jobs.get_mut(job_name) {
                            Some(n) => {
                                *n = n.saturating_sub(1);
                                *n
                            }
                            None => {
                                eprintln!(
                                    "failed to find {job_name} in slurm_jobs"
                                );
                                0
                            }
                        };
                        if count == 0 {
                            // delete the submit script and output file
                            dump.send(job_name.to_string());
                            dump.send(format!("{job_name}.out"));
                            // job arrays write one output file per task
                            for f in array_outputs(job_name) {
                                dump.send(f);
                            }
                        }
                    }
                    Err(e) => {
                        if e.is_error_in_output() {
                            let filename = job.filename.clone();
                            if !failed_jobs.contains(&filename) {
                                log::warn!("job failed with `{e}`");
                                failed_jobs.insert(filename);
                            }
                        } else if failed_jobs.contains(&job.filename) {
                            // already gave up on this job below; it stays in
                            // cur_jobs only so it is reported as failed
                        } else if !qstat.contains(&job.job_id) {
                            // to avoid temporary file system issues, check a
                            // few times before resubmitting. this should avoid
                            // the case I've been seeing where I end up with 70+
                            // .out_## files in Molpro. the jobs are obviously
                            // running and finishing, but the output files
                            // aren't appearing until after I've already
                            // resubmitted
                            let retry = retries
                                .entry(job.filename.clone())
                                .or_insert(MAX_RETRIES);
                            if *retry == 0 {
                                // just overwrite the existing job with
                                // the resubmitted version
                                let time = job.modtime(program.outfile(job));
                                if time > job.modtime {
                                    // file has been updated since we last
                                    // looked at it, so need to look again
                                    job.modtime = time;
                                } else {
                                    // actual resubmission path
                                    let original = job
                                        .filename
                                        .trim_end_matches("_redo")
                                        .to_owned();
                                    let count = resub_counts
                                        .entry(original.clone())
                                        .or_insert(0);
                                    let why = job_failures
                                        .entry(job.job_id.clone())
                                        .or_insert_with(|| {
                                            queue.job_failure(&job.job_id)
                                        })
                                        .as_ref()
                                        .map(|w| format!(" ({w})"))
                                        .unwrap_or_default();
                                    if *count >= max_resubs {
                                        eprintln!(
                                            "giving up on {original}: \
                                             resubmitted {count} time(s) and its \
                                             output never appeared{why}. check \
                                             {}.out for the scheduler's error \
                                             (set PSQS_MAX_RESUB to change \
                                             the limit)",
                                            job.pbs_file
                                        );
                                        failed_jobs
                                            .insert(job.filename.clone());
                                        continue;
                                    }
                                    *count += 1;
                                    eprintln!(
                                        "resubmitting {} (id={}, attempt \
                                         {}/{max_resubs}) for {:?}{why}",
                                        job.filename, job.job_id, *count, e
                                    );
                                    if *NO_RESUB {
                                        eprintln!(
                                            "resubmission disabled by \
					 NO_RESUB environment \
					 variable, exiting"
                                        );
                                        std::process::exit(1);
                                    }
                                    failed_jobs.remove(&job.filename);
                                    // copy the job into resub and plan to
                                    // remove it from cur_jobs
                                    resub.push(job.clone());
                                    to_remove.push(i);
                                }
                            } else {
                                *retry -= 1;
                            }
                        }
                    }
                }
            }
            // have to remove the highest index first so sort and reverse
            let r = std::time::Instant::now();
            to_remove.sort();
            to_remove.reverse();
            for i in &to_remove {
                cur_jobs.swap_remove(*i);
            }
            time.removing += r.elapsed();
            // submit resubs
            let works = resub.resubmit();
            for ResubOutput {
                jobs,
                slurm_jobs: sj,
                job_id,
                writing_input: wi,
                writing_script: ws,
                submitting: ss,
            } in works
            {
                slurm_jobs.extend(sj);
                time.writing_input += wi;
                time.writing_script += ws;
                time.submitting_script += ss;
                qstat.insert(job_id);
                cur_jobs.extend(jobs);
            }
            log::debug!(
                "finished {} jobs in {:.1} s",
                finished,
                loop_time.elapsed().as_millis() as f64 / 1000.0
            );
            if cur_jobs.len().saturating_sub(failed_jobs.len()) == 0
                && out_of_jobs
            {
                dump.shutdown();
                if !failed_jobs.is_empty() {
                    if let Check::Some { check_dir, .. } = &check {
                        Self::do_checkpoint(
                            &cur_jobs,
                            last_chunk,
                            &jobs_init,
                            queue.chunk_size(),
                            check_dir,
                            dst,
                        );
                    }
                    let failed_indices: Vec<_> =
                        cur_jobs.into_iter().map(|job| job.index).collect();
                    return Err(failed_indices);
                }
                eprintln!("{time}");
                return Ok(job_time);
            }
            if finished == 0 {
                wait(queue, &mut time, iter, remaining);
                match queue.poll_status() {
                    Some(status) => qstat = status,
                    // keep the last list, so that running jobs are not taken
                    // for finished ones whose output never appeared
                    None => eprintln!(
                        "could not check the queue, keeping the previous list \
                         of {} running jobs",
                        qstat.len()
                    ),
                }
            } else if total_jobs - remaining
                > *cleanup_intervals.peek().unwrap_or(&total_jobs)
            {
                wait(queue, &mut time, iter, remaining);
                cleanup_intervals.next();
            }
            if let Check::Some {
                check_int,
                check_dir,
            } = &check
                && *check_int > 0
                && iter % check_int == 0
            {
                Self::do_checkpoint(
                    &cur_jobs,
                    last_chunk,
                    &jobs_init,
                    queue.chunk_size(),
                    check_dir,
                    dst,
                );
            }
            iter += 1;
        }
    }

    /// load a checkpoint from the `checkpoint` file, storing the energies in
    /// `dst` and returning the list of remaining jobs
    fn load_checkpoint(checkpoint: &str, dst: &mut [Self::Item]) -> Vec<Job>
    where
        Self::Item: Clone + for<'a> Deserialize<'a>,
    {
        let Ok(f) = std::fs::File::open(checkpoint) else {
            panic!("failed to open {checkpoint}");
        };
        let Checkpoint { dst: d, jobs } = serde_json::from_reader(f).unwrap();
        dst.clone_from_slice(&d);
        jobs
    }

    /// Create a [`Checkpoint`] from `dst` and `jobs` and write it to
    /// `check_dir`/`checkpoint`.
    ///
    /// To avoid problems with interrupted writes, this functions creates an
    /// intermediate temporary file first in `check_dir` and renames it to the
    /// destination.
    fn write_checkpoint(
        check_dir: &str,
        checkpoint: &str,
        dst: Vec<Self::Item>,
        jobs: Vec<Job>,
    ) where
        Self::Item: Serialize,
    {
        let checkpoint = Path::new(check_dir).join(checkpoint);
        let c = Checkpoint { dst, jobs };
        log::info!("writing checkpoint to {}", checkpoint.display());
        let Ok(tmp) = NamedTempFile::new_in(check_dir) else {
            log::error!("failed to create temporary file for checkpoint");
            return;
        };
        if serde_json::to_writer_pretty(&tmp, &c).is_err() {
            log::error!("failed to write checkpoint to temporary file");
            return;
        }
        if let Err(e) = tmp.persist(&checkpoint) {
            log::error!(
                "failed to rename temporary file to {} with {e:?}",
                checkpoint.display()
            )
        };
    }

    fn do_checkpoint(
        cur_jobs: &[Job],
        last_chunk: Option<usize>,
        jobs_init: &[Job],
        chunk_size: usize,
        check_dir: &str,
        dst: &mut [<Self as Drain>::Item],
    ) where
        Self::Item: Serialize + Clone,
    {
        let mut cur_jobs = cur_jobs.to_vec();
        // +1 because after the first chunk (chunk_num = 0) is written,
        // we want to slice from the next chunk on
        let cn = match last_chunk {
            Some(n) => n + 1,
            None => 0,
        };
        cur_jobs.extend(
            jobs_init[(cn * chunk_size).min(jobs_init.len())..].to_vec(),
        );
        Self::write_checkpoint(check_dir, "chk.json", dst.to_vec(), cur_jobs);
    }

    /// Returns the number of chunks received
    #[allow(clippy::too_many_arguments)]
    fn receive_jobs<Q>(
        &self,
        program: &dyn Program,
        chunks: &mut Peekable<Fuse<Enumerate<ChunksMut<Job>>>>,
        job_limit: usize,
        cur_jobs: &mut Vec<Job>,
        queue: &Q,
        dir: &str,
        slurm_jobs: &mut HashMap<String, usize>,
        time: &mut timer::Timer,
        qstat: &mut HashSet<String>,
        last_chunk: &mut Option<usize>,
    ) -> usize
    where
        Self: Sync,
        Q: Queue + ?Sized,
        <Self as Drain>::Item: Clone + Serialize,
    {
        use rayon::prelude::*;
        let nchunks = (job_limit - cur_jobs.len()) / queue.chunk_size();
        let array_size = queue.array_size();
        if array_size > 1 {
            return self.receive_arrays(
                program, chunks, nchunks, array_size, cur_jobs, queue, dir,
                slurm_jobs, time, qstat, last_chunk,
            );
        }
        let works: Vec<_> = chunks
            .borrow_mut()
            .take(nchunks)
            // NOTE par_bridge does NOT preserve order
            .par_bridge()
            .map(|(chunk_num, jobs)| {
                let now = std::time::Instant::now();
                let (slurm_jobs, wi, ws, ss) = queue.build_chunk(
                    program,
                    dir,
                    jobs,
                    chunk_num,
                    self.procedure(),
                );
                let job_id = jobs[0].job_id.clone();
                let elapsed = now.elapsed();
                log::debug!(
                    "submitted chunk {} after {:.1} s",
                    chunk_num,
                    elapsed.as_millis() as f64 / 1000.0
                );
                (jobs.to_vec(), slurm_jobs, job_id, wi, ws, ss, chunk_num)
            })
            .collect();
        let ret = works.len();
        for (jobs, sj, job_id, wi, ws, ss, cn) in works {
            slurm_jobs.extend(sj);
            time.writing_input += wi;
            time.writing_script += ws;
            time.submitting_script += ss;
            qstat.insert(job_id);
            cur_jobs.extend(jobs);
            // necessary because par_bridge may swap order
            if let Some(n) = *last_chunk {
                *last_chunk = Some(usize::max(n, cn))
            } else {
                *last_chunk = Some(cn);
            }
        }
        ret
    }

    /// Like [`Drain::receive_jobs`], but submit the chunks as job arrays of
    /// up to `array_size` tasks (one task per chunk). A group with a single
    /// chunk is submitted as an ordinary job.
    #[allow(clippy::too_many_arguments)]
    fn receive_arrays<Q>(
        &self,
        program: &dyn Program,
        chunks: &mut Peekable<Fuse<Enumerate<ChunksMut<Job>>>>,
        nchunks: usize,
        array_size: usize,
        cur_jobs: &mut Vec<Job>,
        queue: &Q,
        dir: &str,
        slurm_jobs: &mut HashMap<String, usize>,
        time: &mut timer::Timer,
        qstat: &mut HashSet<String>,
        last_chunk: &mut Option<usize>,
    ) -> usize
    where
        Self: Sync,
        Q: Queue + ?Sized,
        <Self as Drain>::Item: Clone + Serialize,
    {
        use rayon::prelude::*;
        let taken: Vec<(usize, &mut [Job])> =
            chunks.borrow_mut().take(nchunks).collect();
        let ret = taken.len();
        let mut groups: Vec<Vec<(usize, &mut [Job])>> = Vec::new();
        for chunk in taken {
            match groups.last_mut() {
                Some(g) if g.len() < array_size => g.push(chunk),
                _ => groups.push(vec![chunk]),
            }
        }
        let works: Vec<_> = groups
            .into_par_iter()
            .map(|mut group| {
                let now = std::time::Instant::now();
                let (sj, wi, ws, ss) = if group.len() == 1 {
                    let (n, jobs) = &mut group[0];
                    queue.build_chunk(program, dir, jobs, *n, self.procedure())
                } else {
                    queue.build_array(
                        program,
                        dir,
                        &mut group,
                        self.procedure(),
                    )
                };
                let last = group.iter().map(|(n, _)| *n).max().unwrap();
                log::debug!(
                    "submitted chunks {}..={last} after {:.1} s",
                    group[0].0,
                    now.elapsed().as_millis() as f64 / 1000.0
                );
                let jobs: Vec<Job> =
                    group.iter().flat_map(|(_, j)| j.to_vec()).collect();
                let job_id = jobs[0].job_id.clone();
                (jobs, sj, job_id, wi, ws, ss, last)
            })
            .collect();
        for (jobs, sj, job_id, wi, ws, ss, cn) in works {
            slurm_jobs.extend(sj);
            time.writing_input += wi;
            time.writing_script += ws;
            time.submitting_script += ss;
            qstat.insert(job_id);
            cur_jobs.extend(jobs);
            *last_chunk = Some(last_chunk.map_or(cn, |n| n.max(cn)));
        }
        ret
    }
}

/// The per-task scheduler output files (`script_N.out`) of the job array
/// whose submit script is `script`. Empty for ordinary submit scripts.
fn array_outputs(script: &str) -> Vec<String> {
    let path = Path::new(script);
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return Vec::new();
    };
    if !name.starts_with("array") {
        return Vec::new();
    }
    let dir = path.parent().unwrap_or(Path::new("."));
    let prefix = format!("{name}_");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|f| f.starts_with(&prefix) && f.ends_with(".out"))
        .map(|f| dir.join(f).to_string_lossy().into_owned())
        .collect()
}

/// The maximum number of times a single job is resubmitted after its output
/// fails to appear. Defaults to 3 and can be changed with the
/// `PSQS_MAX_RESUB` environment variable.
fn max_resubmissions() -> usize {
    const DEFAULT: usize = 3;
    match std::env::var("PSQS_MAX_RESUB") {
        Ok(v) => v.trim().parse().unwrap_or_else(|_| {
            eprintln!(
                "ignoring PSQS_MAX_RESUB={v:?}: not a whole number, \
                 using {DEFAULT}"
            );
            DEFAULT
        }),
        Err(_) => DEFAULT,
    }
}

fn to_secs(time: timeval) -> f64 {
    time.tv_sec as f64 + time.tv_usec as f64 / 1e6
}

/// return the CPU time used by the current process in seconds
fn get_cpu_time() -> f64 {
    unsafe {
        let mut rusage = std::mem::MaybeUninit::uninit();
        let res = libc::getrusage(RUSAGE_SELF, rusage.as_mut_ptr());
        if res != 0 {
            return 0.0;
        }
        let rusage = rusage.assume_init();
        to_secs(rusage.ru_stime) + to_secs(rusage.ru_utime)
    }
}

fn wait<Q>(queue: &Q, time: &mut timer::Timer, iter: usize, remaining: usize)
where
    Q: Queue + ?Sized,
{
    let date = jiff::Zoned::now().strftime("%Y-%m-%d %H:%M:%S");
    eprintln!(
        "[iter {iter} {date} {:.1} CPU s] {remaining} jobs remaining",
        get_cpu_time()
    );
    let d = time::Duration::from_secs(queue.sleep_int() as u64);
    time.sleeping += d;
    thread::sleep(d);
}

pub(crate) struct Opt;

impl Drain for Opt {
    type Item = Geom;

    fn procedure(&self) -> Procedure {
        Procedure::Opt
    }

    fn keep_files(&self) -> bool {
        true
    }

    fn set_result(
        &self,
        dst: &mut [Self::Item],
        job: &mut Job,
        res: ProgramResult,
    ) {
        dst[job.index] = Geom::Xyz(res.cart_geom.unwrap());
    }
}

#[derive(Deserialize, Serialize)]
struct Checkpoint<T> {
    dst: Vec<T>,
    jobs: Vec<Job>,
}

pub(crate) struct Single;

impl Drain for Single {
    type Item = f64;

    fn procedure(&self) -> Procedure {
        Procedure::SinglePt
    }

    fn set_result(
        &self,
        dst: &mut [Self::Item],
        job: &mut Job,
        res: ProgramResult,
    ) {
        dst[job.index] += job.coeff * res.energy;
    }
}

pub(crate) struct Both;

impl Drain for Both {
    type Item = ProgramResult;

    fn procedure(&self) -> Procedure {
        Procedure::Opt
    }

    fn keep_files(&self) -> bool {
        true
    }

    fn set_result(
        &self,
        dst: &mut [Self::Item],
        job: &mut Job,
        res: ProgramResult,
    ) {
        dst[job.index] = res;
    }
}
