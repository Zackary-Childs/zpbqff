[![check](https://github.com/ntBre/pbqff/actions/workflows/check.yml/badge.svg)](https://github.com/ntBre/pbqff/actions/workflows/check.yml)
[![test](https://github.com/ntBre/pbqff/actions/workflows/test.yml/badge.svg)](https://github.com/ntBre/pbqff/actions/workflows/test.yml)

# pbqff
pbqff automates the construction of quartic force fields (QFFs) and the process
of generating [spectral data](https://github.com/ntBre/spectro) from them

# Installation

Install the [Rust toolchain](https://www.rust-lang.org/tools/install) with
rustup. No root access is needed, and the first build automatically downloads
the Rust version pinned in `rust-toolchain.toml`. Then, from the top of this
repository, run

```bash
make install
```

This builds pbqff and the standalone `spectro_bin` in release mode and puts
them in `~/.cargo/bin`, which rustup adds to your `PATH`. (`make install` runs
`cargo install --locked --path crates/pbqff` and the same for
`crates/spectro_bin`.)

On a cluster with several operating systems sharing one home directory, build
separately on each one (for example by setting `CARGO_TARGET_DIR` per OS),
because a binary built against a newer glibc will not run on an older system.

## Quantum chemistry programs

pbqff runs an external program for every single-point energy. It finds each
program through an environment variable, falling back to a default only when
the variable is unset:

| Program | Variable    | Default (local queue) |
|---------|-------------|-----------------------|
| MOPAC   | `MOPAC_CMD` | `/opt/mopac/mopac`    |
| Molpro  | `MOLPRO_CMD`| none, must be set     |
| CFOUR   | `CFOUR_CMD` | `/opt/cfour/cfour`    |
| DFTB+   | `DFTB_CMD`  | `/opt/dftb+/dftb+`    |
| ORCA    | `ORCA_CMD`  | full path of `orca` on the `PATH` |
| Psi4    | `PSI4_CMD`  | `psi4` on the `PATH` (`psi4 -n` with the job's cores on PBS and Slurm) |

Export the variable for each program you use (for example in `~/.bashrc`).
Slurm passes your environment to jobs by default, and the bundled PBS
templates request the same with `#PBS -V`. ORCA has to be called by its full
path for parallel (`%pal`) runs, so set `ORCA_CMD` to the full path if `orca`
is not on the `PATH` of the jobs.

### ORCA templates

An ORCA template is a normal ORCA input with `{{.geom}}` in the coordinate
block (on its own line, or right before the closing `*`), and optionally
`{{.charge}}` and `{{.mult}}`:

```
! B3LYP def2-TZVP VeryTightSCF TightOpt Freq
%pal nprocs 8 end
* xyz {{.charge}} {{.mult}}
{{.geom}}
*
```

pbqff uses the same template for the optimization and for every single
point, so it decides which keywords each one gets. Optimization keywords
(`Opt`, `TightOpt`, `VeryTightOpt`, ...) and frequency keywords (`Freq`,
`NumFreq`, `AnFreq`) are only used for the optimization; the single points
get neither. With `Opt Freq`, ORCA therefore computes the harmonic
frequencies at the optimized geometry, and the output stays in
`opt/opt.out` (`hff/opt/opt.out` for normal coordinates). A warning in
`pbqff.log` flags imaginary modes. If the template has no optimization
keyword, the optimization uses `VeryTightOpt`. The geometry must be given as
Cartesian coordinates.

Older templates with `{{.procedure}}` (and no other optimization or
frequency keyword) still work and give the same inputs as before: it
becomes `Opt` for the optimization, `Freq` for a frequency run and nothing
for the single points. Note that plain `Opt` is ORCA's loose default; for
the reference geometry of a QFF, `VeryTightOpt` in place of
`{{.procedure}}` is better.

### Psi4 templates

A Psi4 template is a normal Psi4 input with `{{.geom}}` in the molecule block
and `{{.procedure}}` where the calculation goes, and optionally `{{.charge}}`
and `{{.mult}}`:

```
memory 4 gb
molecule {
{{.charge}} {{.mult}}
{{.geom}}
}
set {
    basis cc-pvdz
    scf_type df
    e_convergence 10
    d_convergence 10
    g_convergence gau_verytight
}
{{.procedure}}('b3lyp')
```

`{{.procedure}}` becomes `optimize` for the optimization and `energy` for the
single points. `{{.geom}}` becomes the Cartesian coordinates in Å after the
lines `units angstrom`, `no_com`, `no_reorient` and `symmetry c1`, so Psi4
never moves or turns the molecule. Every geometry is also moved 0.31, 0.47
and 0.73 bohr away from the origin: Psi4 looks for symmetry about the origin
whenever the geometry changes, even with `symmetry c1`, and stops with
"Unrecognized point group bits" when a nearly symmetric geometry passes only
some of its tests. The shift changes no energy, and the optimized geometry is
moved back. pbqff reads Psi4's `CURRENT ENERGY` after the template has run,
and takes the reference energy from a single point at the optimized geometry,
written the same way as the displaced points.

The geometry must be given as Cartesian coordinates. pbqff stops before
anything runs if the template has no `{{.procedure}}`, runs an optimization,
frequency, Hessian or gradient of its own (it would run at every point), or
sets the units to bohr.

If the optimization runs out of steps (`geom_maxiter`) without converging,
pbqff stops. With `geom_opt_fail_continue = true` it continues from the last
geometry the optimization reached instead: the reference energy comes from a
single point there, and `pbqff.out` says that the optimization did not
converge. That geometry is not a stationary point, so the frequencies are
only as good as it is. Any other Psi4 error during the optimization (an SCF
that does not converge, a missing basis set) still stops pbqff.

### Psi4 on a GPU (cuEST)

With `gpu = true`, every Psi4 calculation runs on a GPU through NVIDIA's
cuEST. pbqff starts every input with `set use_cuest true` and `set
cuest_mixed_precision false`: mixed precision is cuEST's faster default, but
a QFF needs every energy to full double precision (a
`cuest_mixed_precision` in the template comes later and wins). The jobs then
use `gpu_queue_template`, and need the cuEST build of Psi4 (`conda install
"conda-forge/label/psi4_dev::psi4=*=cuda*" -c conda-forge`) and node-local
scratch. The template must not set `use_cuest` itself, and must use density
fitting (`scf_type df`, the default), since cuEST gives wrong energies
otherwise. With `gpu = false`, cuEST options in the template are an error,
because the CPU build of Psi4 does not know them.

With both job templates in the input file, `gpu` alone switches between CPU
and GPU. For example, on a Slurm cluster whose GPUs are in a partition called
`gpuq`:

```
gpu = true
queue_template = """#!/bin/bash
#SBATCH --job-name={{.basename}}
#SBATCH --ntasks=1
#SBATCH --cpus-per-task=8
#SBATCH -o {{.filename}}.out
#SBATCH --no-requeue
#SBATCH --mem=16gb

source ~/miniforge3/etc/profile.d/conda.sh
conda activate psi4-cpu
export PSI_SCRATCH=/tmp/$USER/$SLURM_JOB_ID
mkdir -p $PSI_SCRATCH
trap 'rm -rf $PSI_SCRATCH' EXIT
export PSI4_CMD="psi4 -n $SLURM_CPUS_PER_TASK"
"""
gpu_queue_template = """#!/bin/bash
#SBATCH --job-name={{.basename}}
#SBATCH -p gpuq
#SBATCH --gpus=1
#SBATCH --ntasks=1
#SBATCH --cpus-per-task=8
#SBATCH -o {{.filename}}.out
#SBATCH --no-requeue
#SBATCH --mem=32gb

source ~/miniforge3/etc/profile.d/conda.sh
conda activate psi4-cuest
export PSI_SCRATCH=/tmp/$USER/$SLURM_JOB_ID
mkdir -p $PSI_SCRATCH
trap 'rm -rf $PSI_SCRATCH' EXIT
export PSI4_CMD="psi4 -n $SLURM_CPUS_PER_TASK"
"""
```

Without a `gpu_queue_template`, GPU runs use the `queue_template`, or the
bundled GPU template (one GPU, 8 cores, 32 GB, no partition). Every point is
a separate Psi4 run, so the GPU start-up time is paid once per point;
`chunk_size` puts many points in one job.

cuEST's DFT grid always uses Stratmann partitioning (`dft_nuclear_scheme` is
ignored) and does not turn with the molecule, so DFT energies from the GPU
can differ from the CPU's by more than a QFF tolerates. Compare a GPU QFF
against a CPU one before relying on it.

## Running the tests

```bash
make test SHORT=1
```

or, equivalently,

```bash
PSQS_NO_RESUB=1 cargo test --workspace --all-features
```

The integration tests run real MOPAC calculations, so `MOPAC_CMD` must point to
a working MOPAC (the open-source releases at
https://github.com/openmopac/mopac/releases work). `PSQS_NO_RESUB=1` makes a
failed job submission stop the run instead of retrying. Snapshot tests that
change on purpose are reviewed and accepted with `cargo insta review`
(`cargo install cargo-insta`).

## Environment variables

| Variable          | Effect |
|-------------------|--------|
| `PSQS_MAX_RESUB`  | How many times one job is resubmitted when its output never appears before pbqff gives up on it (default 3). |
| `PSQS_NO_RESUB`   | If set, stop at the first failed submission or resubmission instead of retrying. Meant for tests. |
| `RUST_LOG`        | How much pbqff logs to `pbqff.log`: `error`, `warn` (default), `info`, `debug` or `trace`. |

# Coordinate Types
pbqff supports running QFFs in the following coordinate systems:
- Symmetry-internal coordinates (SICs) via
  [intder](https://github.com/ntBre/intder)
- Cartesian coordinates
- Normal coordinates

The normal coordinates are determined automatically by running a Cartesian
harmonic force field.

# Programs and Queues
pbqff supports MOPAC, Molpro, CFOUR, DFTB+, ORCA, and Psi4 (on CPUs, or on GPUs
through cuEST) for computing single-point energies, and the PBS and Slurm queuing systems (plus a local queue) via [psqs](https://github.com/ntBre/psqs)

## Slurm
With `queue = "slurm"`, pbqff writes one Slurm script per chunk of
`chunk_size` calculations, submits it with `sbatch` and checks on it with
`squeue`. The bundled templates (used when the input has no
`queue_template`) match the PBS ones: the same memory and cores, and for
Molpro the same `module load molpro` and scratch directory in `/tmp`. They
set no `--time` or `--partition`, since those depend on the cluster; add them
in a `queue_template` if the default partition's time limit is too short.
A Slurm template uses the same placeholders as a PBS one, for example:
```
queue_template = """#!/bin/bash
#SBATCH --job-name={{.basename}}
#SBATCH --ntasks=1
#SBATCH --cpus-per-task=1
#SBATCH -o {{.filename}}.out
#SBATCH --no-requeue
#SBATCH --mem=8gb
#SBATCH --time=2-00:00:00

module load molpro
export MOLPRO_CMD="molpro -t $SLURM_CPUS_PER_TASK --no-xml-output"
"""
```
Slurm starts each job in the directory it was submitted from and passes your
environment on, so no `cd` is needed. Molpro jobs run in the directory of
their script (`pts/` and so on), as on PBS: the script is submitted from
there, and `{{.filename}}` and the input files are base names. Other programs
run in the directory pbqff runs in.

If `squeue` fails, pbqff tries again a few times and then keeps its previous
list of running jobs, instead of treating every job as finished. When a job's
output never appears, the messages about resubmitting it (or giving up on it)
include what `sacct` says about the job if it ended badly, for example
`OUT_OF_MEMORY` or `TIMEOUT`, with a hint about what to change. The same
retrying applies to `qstat` on PBS.

# Input
An example input file for a Mopac QFF on *c*-C<sub>3</sub>H<sub>2</sub> looks like:
```
geometry = """
C
C 1 CC
C 1 CC 2 CCC
H 2 CH 1 HCC 3 180.0
H 3 CH 1 HCC 2 180.0

CC =                  1.42101898
CCC =                55.60133141
CH =                  1.07692776
HCC =               147.81488230
"""
coord_type = "sic"
program = "mopac"
queue = "slurm"
template = """scfcrt=1.D-21 aux(precision=14 comp xp xs xw) PM6 THREADS=1 \
external=testfiles/params.dat"""
check_int = 100
```

Only `geometry`, `coord_type`, `program`, `queue` and `template` are
required (SIC runs also need an `intder.in` next to the input file). The other
keys have defaults:

| Key            | Default | Meaning |
|----------------|---------|---------|
| `optimize`     | `true`  | Optimize the geometry first. A Z-matrix geometry needs this. |
| `charge`       | `0`     | Molecular charge, available in templates as `{{.charge}}`. |
| `multiplicity` | `1`     | Spin multiplicity 2S + 1, available as `{{.mult}}`, and 2S (Molpro's `spin=`) as `{{.spin}}`. If it is not 1, the template must use one of these (or, for MOPAC, a keyword such as `DOUBLET`), otherwise pbqff stops instead of silently running a singlet. |
| `step_size`    | `0.005` | Displacement size. |
| `sleep_int`    | `1` for `local`, `60` otherwise | Seconds between checks on running jobs. |
| `job_limit`    | `1024`  | Maximum number of calculations in the queue at once. |
| `chunk_size`   | `1`     | Calculations per submitted job. |
| `array_size`   | `0`     | Submit this many chunks as one Slurm/PBS job array instead of one job per chunk. `0` turns arrays off. Slurm allows 1001 tasks per array by default. |
| `check_int`    | `0`     | Write a checkpoint every this many polling iterations, so a failed run can be resumed with `pbqff -c`. `0` turns checkpoints off. |
| `findiff`      | `false` | Use finite differences instead of a least-squares fit (normal coordinates only). |
| `weights`      | none    | Atomic masses, one per atom in geometry order. |
| `gpu`          | `false` | Psi4 only: run every calculation on a GPU through cuEST (see above). |
| `gpu_queue_template` | `queue_template` | The job template for `gpu = true`, so that `gpu` alone switches between CPU and GPU. |
| `geom_opt_fail_continue` | `false` | Psi4 only: if the optimization runs out of steps, continue the QFF from the last geometry it reached instead of stopping (see below). |

Mistyped or missing keys, a `weights` list of the wrong length, and similar
problems are reported in the terminal before anything is submitted.

## Rerunning the anharmonic analysis

pbqff writes its Spectro input to `freqs/`. For Cartesian and SIC QFFs this
includes the Cartesian force constants (`fort.15`, `fort.30`, `fort.40`, in
Hartree and bohr), so the VPT2 step can be rerun without redoing any single
points:

```bash
spectro_bin freqs/spectro.in
```

For an isotopologue from the same force field, copy `spectro.in`, change the
second number on the first header line from `1` to `-1` (which tells Spectro to
read masses), and list the new masses under `WEIGHT`: the number of entries,
then one line per substituted atom with its 1-based position in the geometry
and its mass. For example, deuterating atoms 4 and 5:

```
# WEIGHT #############
    2
    4    2.014102
    5    2.014102
``` Normal-coordinate QFFs write
`freqs/finish.spectro` instead, which reruns the same molecule with
`spectro_bin -f freqs/finish.spectro`; isotopologues need a Cartesian or SIC
QFF.

# qffbuddy
An optional GUI for preparing input files and running pbqff is also included in
the qffbuddy directory

# Citations
For `pbqff` itself, please cite B. R. Westbrook and R. C. Fortenberry. "pbqff:
Push-Button Quartic Force Fields." *J. Chem. Theory Comput.*, 2023. DOI:
[10.1021/acs.jctc.3c00129](https://doi.org/10.1021/acs.jctc.3c00129)

```
@article{Westbrook23_pbqff,
  author = {Brent R. Westbrook and Ryan C. Fortenberry},
  title = {pbqff: Push-Button Quartic Force Fields},
  journal = {J. Chem. Theory Comput.},
  volume = 19,
  number = 9,
  pages = {2606-2615},
  year = 2023,
}
```

If you use symmetry-internal coordinates, you may also want to cite the original
`INTDER` code by Wesley Allen:

```
@misc{intder,
 author = {W. D. Allen and coworkers},
 note = {$INTDER\ 2005$ is a General Program Written by W. D. Allen and Coworkers, which Performs Vibrational Analysis and Higher-Order Non-Linear Transformations.},
 year = {2005}
}
```

And for the original VPT2 code in `SPECTRO`, you can cite

```
@incollection{spectro91,
 address = {Greenwich, Connecticut},
 author = {J. F. Gaw and A. Willets and W. H. Green and N. C. Handy},
 booktitle = {Advances in Molecular Vibrations and Collision Dynamics},
 editor = {Joel M. Bowman and Mark A. Ratner},
 pages = {170-185},
 publisher = {JAI Press, Inc.},
 title = {{SPECTRO: A} Program for the Derivation of Spectroscopic Constants From Provided Quartic Force Fields and Cubic Dipole Fields},
 year = {1991}
}
```

# Disclaimer

I still need to pick a license for this project, but for now here's an important
disclaimer from the MIT License:

THE SOFTWARE IS PROVIDED “AS IS”, WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS
FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR
COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER
IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN
CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

I am happy to look at issues and want to fix them, but my responses may be
delayed.

# TODOs
- [ ] factor out commonality in first part of `CoordType::run`
- [ ] use or delete `Fitted` trait
  - `Findiff` actually has some default methods that make it useful, but
    `Fitted` doesn't provide any default methods and isn't used as a bound
