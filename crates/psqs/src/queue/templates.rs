//! Bundled submission-script templates used by PBQFF.

pub const PBS_MOPAC: &str = r#"#!/bin/sh
#PBS -N {{.basename}}
#PBS -S /bin/bash
#PBS -j oe
#PBS -o {{.filename}}.out
#PBS -W umask=022
#PBS -l walltime=1000:00:00
#PBS -l ncpus=1
#PBS -l mem=1gb
#PBS -q workq
#PBS -V

module load openpbs

export WORKDIR=$PBS_O_WORKDIR
cd $WORKDIR

export MOPAC_CMD=${MOPAC_CMD:-mopac}
"#;

pub const PBS_MOLPRO: &str = r#"#!/bin/sh
#PBS -N {{.basename}}
#PBS -S /bin/bash
#PBS -j oe
#PBS -o {{.basename}}.out
#PBS -W umask=022
#PBS -l walltime=1000:00:00
#PBS -l ncpus=1
#PBS -l mem=8gb
#PBS -q workq
#PBS -V

module load openpbs molpro

export WORKDIR=$PBS_O_WORKDIR
export TMPDIR=/tmp/$USER/$PBS_JOBID
cd $WORKDIR
mkdir -p $TMPDIR
trap 'rm -rf $TMPDIR' EXIT

export MOLPRO_CMD=${MOLPRO_CMD:-"molpro -t $NCPUS --no-xml-output"}
"#;

pub const PBS_CFOUR: &str = r#"#!/bin/sh
#PBS -N {{.basename}}
#PBS -S /bin/bash
#PBS -j oe
#PBS -o {{.filename}}.out
#PBS -W umask=022
#PBS -l walltime=1000:00:00
#PBS -l ncpus=1
#PBS -l mem=8gb
#PBS -q workq
#PBS -V

module load openpbs

export WORKDIR=$PBS_O_WORKDIR
cd $WORKDIR

export CFOUR_CMD=${CFOUR_CMD:-xcfour}
"#;

pub const PBS_DFTBPLUS: &str = r#"#!/bin/sh
#PBS -N {{.basename}}
#PBS -S /bin/bash
#PBS -j oe
#PBS -o {{.filename}}.out
#PBS -W umask=022
#PBS -l walltime=1000:00:00
#PBS -l ncpus=1
#PBS -l mem=8gb
#PBS -q workq
#PBS -V

module load openpbs

export WORKDIR=$PBS_O_WORKDIR
cd $WORKDIR

export DFTB_CMD=${DFTB_CMD:-dftb+}
"#;

pub const PBS_ORCA: &str = r#"#!/bin/bash
#PBS -N {{.basename}}
#PBS -S /bin/bash
#PBS -j oe
#PBS -o {{.filename}}.out
#PBS -l mem=16gb
#PBS -l nodes=1:ppn=8
#PBS -l walltime=2150:00:00
#PBS -q workq
#PBS -V

module load openpbs

export OMP_NUM_THREADS=8
export ORCA_DIR=${ORCA_DIR:-$(dirname "$(command -v orca)")}
export XTBEXE=$ORCA_DIR/xtb/xtb-dist/bin/xtb
export PATH=$ORCA_DIR:$ORCA_DIR/xtb/xtb-dist/bin:$PATH
export WORKDIR=$PBS_O_WORKDIR
export TMPDIR=/tmp/$USER.$PBS_JOBID

mkdir -p "$TMPDIR"
trap 'rm -rf "$TMPDIR"' EXIT
cd "$WORKDIR"

run_orca() {
    input=$1
    name=$(basename "${input%.inp}")
    scratch="$TMPDIR/$name"
    mkdir -p "$scratch"
    cp "$input" "$scratch/$name.inp" || return
    (
        cd "$scratch" || exit 1
        "$ORCA_DIR/orca" "$name.inp" '--bind-to core:overload-allowed --use-hwthread-cpus'
    )
    status=$?
    rm -rf "$scratch"
    return $status
}
ORCA_CMD=run_orca
"#;

pub const PBS_PSI4: &str = r#"#!/bin/sh
#PBS -N {{.basename}}
#PBS -S /bin/bash
#PBS -j oe
#PBS -o {{.filename}}.out
#PBS -W umask=022
#PBS -l walltime=1000:00:00
#PBS -l ncpus=1
#PBS -l mem=8gb
#PBS -q workq
#PBS -V

module load openpbs

export WORKDIR=$PBS_O_WORKDIR
export PSI_SCRATCH=/tmp/$USER/$PBS_JOBID
cd $WORKDIR
mkdir -p $PSI_SCRATCH
trap 'rm -rf $PSI_SCRATCH' EXIT

export PSI4_CMD=${PSI4_CMD:-"psi4 -n $NCPUS"}
"#;

// The GPU templates are for gpu = true (Psi4 with cuEST): one GPU, eight CPU
// threads for the work cuEST leaves on the host, and node-local scratch,
// which cuEST requires. The Psi4 found first on the PATH (or PSI4_CMD) must
// be a cuEST build. Many clusters also need a GPU queue or partition (on
// Magnolia, #SBATCH -p gpuq); put it in a gpu_queue_template.
pub const PBS_PSI4_GPU: &str = r#"#!/bin/sh
#PBS -N {{.basename}}
#PBS -S /bin/bash
#PBS -j oe
#PBS -o {{.filename}}.out
#PBS -W umask=022
#PBS -l walltime=1000:00:00
#PBS -l select=1:ncpus=8:ngpus=1:mem=32gb
#PBS -q workq
#PBS -V

module load openpbs

export WORKDIR=$PBS_O_WORKDIR
export PSI_SCRATCH=/tmp/$USER/$PBS_JOBID
cd $WORKDIR
mkdir -p $PSI_SCRATCH
trap 'rm -rf $PSI_SCRATCH' EXIT

export PSI4_CMD=${PSI4_CMD:-"psi4 -n $NCPUS"}
"#;

// The Slurm templates follow the PBS ones: the same resources, modules,
// scratch directories and program commands. Slurm starts jobs in the
// directory they were submitted from and passes the environment on by
// default, so there is no `cd $WORKDIR`; `--export=ALL` only makes that
// explicit, like `#PBS -V`. There is no --time or --partition, since those
// depend on the cluster; add them in a queue_template if the default
// partition's time limit is too short.

pub const SLURM_MOPAC: &str = r#"#!/bin/bash
#SBATCH --job-name={{.basename}}
#SBATCH --ntasks=1
#SBATCH --cpus-per-task=1
#SBATCH -o {{.filename}}.out
#SBATCH --no-requeue
#SBATCH --mem=1gb
#SBATCH --export=ALL

export MOPAC_CMD=${MOPAC_CMD:-mopac}
echo $SLURM_JOB_ID
date
hostname
"#;

pub const SLURM_MOLPRO: &str = r#"#!/bin/bash
#SBATCH --job-name={{.basename}}
#SBATCH --ntasks=1
#SBATCH --cpus-per-task=1
#SBATCH -o {{.basename}}.out
#SBATCH --no-requeue
#SBATCH --mem=8gb
#SBATCH --export=ALL

module load molpro

export TMPDIR=/tmp/$USER/$SLURM_JOB_ID
mkdir -p $TMPDIR
trap 'rm -rf $TMPDIR' EXIT

export MOLPRO_CMD=${MOLPRO_CMD:-"molpro -t ${SLURM_CPUS_PER_TASK:-1} --no-xml-output"}
"#;

pub const SLURM_CFOUR: &str = r#"#!/bin/bash
#SBATCH --job-name={{.basename}}
#SBATCH --ntasks=1
#SBATCH --cpus-per-task=1
#SBATCH -o {{.filename}}.out
#SBATCH --no-requeue
#SBATCH --mem=8gb
#SBATCH --export=ALL

export CFOUR_CMD=${CFOUR_CMD:-xcfour}
"#;

pub const SLURM_DFTBPLUS: &str = r#"#!/bin/bash
#SBATCH --job-name={{.basename}}
#SBATCH --ntasks=1
#SBATCH --cpus-per-task=1
#SBATCH -o {{.filename}}.out
#SBATCH --no-requeue
#SBATCH --mem=8gb
#SBATCH --export=ALL

export DFTB_CMD=${DFTB_CMD:-dftb+}
"#;

pub const SLURM_ORCA: &str = r#"#!/bin/bash
#SBATCH --job-name={{.basename}}
#SBATCH --nodes=1
#SBATCH --ntasks=8
#SBATCH -o {{.filename}}.out
#SBATCH --no-requeue
#SBATCH --mem=16gb
#SBATCH --export=ALL

export OMP_NUM_THREADS=${SLURM_NTASKS:-1}
export ORCA_DIR=${ORCA_DIR:-$(dirname "$(command -v orca)")}
export XTBEXE=$ORCA_DIR/xtb/xtb-dist/bin/xtb
export PATH=$ORCA_DIR:$ORCA_DIR/xtb/xtb-dist/bin:$PATH
export TMPDIR=/tmp/$USER.$SLURM_JOB_ID

mkdir -p "$TMPDIR"
trap 'rm -rf "$TMPDIR"' EXIT

run_orca() {
    input=$1
    name=$(basename "${input%.inp}")
    scratch="$TMPDIR/$name"
    mkdir -p "$scratch"
    cp "$input" "$scratch/$name.inp" || return
    (
        cd "$scratch" || exit 1
        "$ORCA_DIR/orca" "$name.inp" '--bind-to core:overload-allowed --use-hwthread-cpus'
    )
    status=$?
    rm -rf "$scratch"
    return $status
}
ORCA_CMD=run_orca
"#;

pub const SLURM_PSI4: &str = r#"#!/bin/bash
#SBATCH --job-name={{.basename}}
#SBATCH --ntasks=1
#SBATCH --cpus-per-task=1
#SBATCH -o {{.filename}}.out
#SBATCH --no-requeue
#SBATCH --mem=8gb
#SBATCH --export=ALL

export PSI_SCRATCH=/tmp/$USER/$SLURM_JOB_ID
mkdir -p $PSI_SCRATCH
trap 'rm -rf $PSI_SCRATCH' EXIT

export PSI4_CMD=${PSI4_CMD:-"psi4 -n ${SLURM_CPUS_PER_TASK:-1}"}
"#;

pub const SLURM_PSI4_GPU: &str = r#"#!/bin/bash
#SBATCH --job-name={{.basename}}
#SBATCH --ntasks=1
#SBATCH --cpus-per-task=8
#SBATCH --gpus=1
#SBATCH -o {{.filename}}.out
#SBATCH --no-requeue
#SBATCH --mem=32gb
#SBATCH --export=ALL

export PSI_SCRATCH=/tmp/$USER/$SLURM_JOB_ID
mkdir -p $PSI_SCRATCH
trap 'rm -rf $PSI_SCRATCH' EXIT

export PSI4_CMD=${PSI4_CMD:-"psi4 -n ${SLURM_CPUS_PER_TASK:-1}"}
"#;

pub const LOCAL_MOPAC: &str = "export MOPAC_CMD=${MOPAC_CMD:-/opt/mopac/mopac}
export LD_LIBRARY_PATH=${LD_LIBRARY_PATH:-/opt/mopac/}\n";
pub const LOCAL_MOLPRO: &str = "";
pub const LOCAL_CFOUR: &str = "CFOUR_CMD=${CFOUR_CMD:-/opt/cfour/cfour}\n";
pub const LOCAL_DFTBPLUS: &str = "DFTB_CMD=${DFTB_CMD:-/opt/dftb+/dftb+}\n";
pub const LOCAL_ORCA: &str =
    "ORCA_CMD=${ORCA_CMD:-$(command -v orca || echo orca)}\n";
pub const LOCAL_PSI4: &str = "export PSI4_CMD=${PSI4_CMD:-psi4}\n";
