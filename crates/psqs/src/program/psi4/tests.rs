use std::{fs::read_to_string, str::FromStr};

use insta::assert_snapshot;
use tempfile::NamedTempFile;

use crate::{geom::Geom, program::Template};

use super::*;

const TEMPLATE: &str = "memory 1 gb
molecule {
{{.charge}} 1
{{.geom}}
}
set {
    basis cc-pvdz
    e_convergence 10
    d_convergence 10
}
{{.procedure}}('b3lyp')
";

fn test_job(template: &str) -> (NamedTempFile, Job) {
    let file = NamedTempFile::new().unwrap();
    let job = Job::new(
        file.path().to_string_lossy().to_string(),
        Template::from(template),
        0,
        Geom::from_str(
            "3
water
O  0.0000000000  0.0000000000 -0.0657000000
H  0.0000000000  0.7590000000  0.5214000000
H  0.0000000000 -0.7590000000  0.5214000000
",
        )
        .unwrap(),
        0,
    );
    (file, job)
}

#[test]
fn write_input() {
    let (_file, job) = test_job(TEMPLATE);
    let psi4 = Psi4::default();

    psi4.write_input(&job, Procedure::SinglePt);
    let single_point = read_to_string(psi4.infile(&job)).unwrap();
    assert_snapshot!(single_point, @r#"
    memory 1 gb
    molecule {
    0 1
    units angstrom
    no_com
    no_reorient
    symmetry c1
    O 0.164045000000 0.248713000000 0.320599000000
    H 0.164045000000 1.007713000000 0.907699000000
    H 0.164045000000 -0.510287000000 0.907699000000
    }
    set {
        basis cc-pvdz
        e_convergence 10
        d_convergence 10
    }
    energy('b3lyp')

    # from pbqff: the energy and the geometry it belongs to
    pbqff_mol = psi4.core.get_active_molecule()
    pbqff_xyz = pbqff_mol.geometry().np * psi4.constants.bohr2angstroms
    psi4.core.print_out("\nPBQFF ENERGY {:.15f}\n".format(psi4.variable("CURRENT ENERGY")))
    for pbqff_i in range(pbqff_mol.natom()):
        psi4.core.print_out("PBQFF ATOM {} {:.12f} {:.12f} {:.12f}\n".format(pbqff_mol.symbol(pbqff_i), *pbqff_xyz[pbqff_i]))
    "#);

    // the optimization goes through pbqff_optimize, defined first
    psi4.write_input(&job, Procedure::Opt);
    let opt = read_to_string(psi4.infile(&job)).unwrap();
    assert_eq!(
        opt,
        format!(
            "{OPT_HEADER}{}",
            single_point.replace("energy('b3lyp')", "pbqff_optimize('b3lyp')")
        )
    );

    psi4.write_input(&job, Procedure::Freq);
    let freq = read_to_string(psi4.infile(&job)).unwrap();
    assert_eq!(
        freq,
        single_point.replace("energy('b3lyp')", "frequency('b3lyp')")
    );
}

#[test]
fn write_gpu_input() {
    let (_file, job) = test_job(TEMPLATE);
    Psi4::default().write_input(&job, Procedure::SinglePt);
    let cpu = read_to_string(Psi4::default().infile(&job)).unwrap();

    let gpu = Psi4 { gpu: true };
    gpu.write_input(&job, Procedure::SinglePt);
    let got = read_to_string(gpu.infile(&job)).unwrap();
    assert_eq!(
        got,
        format!(
            "# from pbqff (gpu = true)
set use_cuest true
set cuest_mixed_precision false

{cpu}"
        )
    );
}

/// The optimization's geometry comes back where it was before [SHIFT]: a
/// real Psi4 1.11 output from the input of [write_input] (B3LYP/cc-pVDZ
/// water), whose geometry Psi4 kept at the shifted position.
#[test]
fn read_opt_output() {
    let got = Psi4::default().read_output("testfiles/psi4/opt").unwrap();
    assert_eq!(got.energy, -76.420645402557682);
    assert_eq!(got.time, 2.31);
    let atoms = got.cart_geom.unwrap();
    assert_eq!(atoms.len(), 3);
    let o = &atoms[0];
    assert_eq!(o.atomic_number, 8);
    assert!(o.x.abs() < 1e-11 && o.y.abs() < 1e-11, "{o:?}");
    assert!((o.z - (-0.077505416223)).abs() < 1e-11, "{o:?}");
    let h = &atoms[1];
    assert_eq!(h.atomic_number, 1);
    assert!((h.y - 0.756569873941).abs() < 1e-11, "{h:?}");
}

#[test]
fn read_energy_output() {
    let got = Psi4::default()
        .read_output("testfiles/psi4/energy")
        .unwrap();
    assert_eq!(got.energy, -76.420442525497279);
    assert!(got.time > 0.0);
}

#[test]
fn failed_calculation() {
    let got = Psi4::default().read_output("testfiles/psi4/error");
    assert_eq!(
        got,
        Err(ProgramError::ErrorInOutput(
            "testfiles/psi4/error.out".into()
        ))
    );
}

/// an output that stops before Psi4 finished, as while the job is running
#[test]
fn unfinished_output() {
    let full = read_to_string("testfiles/psi4/energy.out").unwrap();
    let i = full.find("PBQFF ENERGY").unwrap();
    let got = parse_output(&full[..i], "energy.out");
    assert_eq!(got, Err(ProgramError::EnergyNotFound("energy.out".into())));
    let got = Psi4::default().read_output("testfiles/psi4/missing");
    assert!(matches!(got, Err(ProgramError::FileNotFound(_))));
}

#[test]
fn wall_time() {
    assert_eq!(parse_wall_time("0:00:03.67"), Some(3.67));
    assert_eq!(parse_wall_time("1:02:03.50"), Some(3723.5));
    assert_eq!(parse_wall_time("2 days, 0:00:01.00"), Some(172_801.0));
    assert_eq!(parse_wall_time("soon"), None);
}

/// An optimization that ran out of steps (geom_maxiter 2): a real Psi4 1.11
/// output of the optimization input of [write_input]. It is an error for
/// [Psi4::read_output], but [Psi4::failed_opt_geom] gives the last geometry,
/// moved back by [SHIFT].
#[test]
fn failed_optimization() {
    let psi4 = Psi4::default();
    let got = psi4.read_output("testfiles/psi4/opt_failed");
    assert_eq!(
        got,
        Err(ProgramError::ErrorInOutput(
            "testfiles/psi4/opt_failed.out".into()
        ))
    );
    let atoms = psi4.failed_opt_geom("testfiles/psi4/opt_failed").unwrap();
    assert_eq!(atoms.len(), 3);
    assert_eq!(atoms[0].atomic_number, 8);
    assert!(atoms[0].x.abs() < 1e-11 && atoms[0].y.abs() < 1e-11);
    assert!(
        (atoms[0].z - OPT_FAILED_O_Z).abs() < 1e-11,
        "{:?}",
        atoms[0]
    );

    // nothing for a converged optimization or a run that failed otherwise
    assert!(psi4.failed_opt_geom("testfiles/psi4/opt").is_none());
    assert!(psi4.failed_opt_geom("testfiles/psi4/error").is_none());
    assert!(psi4.failed_opt_geom("testfiles/psi4/missing").is_none());
}

/// the oxygen's z in testfiles/psi4/opt_failed.out, 0.308793583790 Å, moved
/// back by SHIFT
const OPT_FAILED_O_Z: f64 = 0.308793583790 - SHIFT[2];
