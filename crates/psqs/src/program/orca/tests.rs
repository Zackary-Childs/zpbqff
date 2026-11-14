use std::{fs::read_to_string, str::FromStr};

use insta::{assert_debug_snapshot, assert_snapshot};
use tempfile::NamedTempFile;

use crate::{geom::Geom, program::Template};

use super::*;

fn test_job(template: &str) -> (NamedTempFile, Job) {
    let file = NamedTempFile::new().unwrap();
    let job = Job::new(
        file.path().to_string_lossy().to_string(),
        Template::from(template),
        -1,
        Geom::from_str(
            "3
water
O  0.00000000 -0.71603315  0.00000000
H  0.00000000 -0.14200298  0.77844804
H -0.00000000 -0.14200298 -0.77844804
",
        )
        .unwrap(),
        0,
    );
    (file, job)
}

#[test]
fn write_input() {
    // a template from before {{.procedure}} was optional gives the same
    // inputs as before
    let template = "! B3LYP def2-SVP VeryTightSCF {{.procedure}}

* xyz {{.charge}} 1
{{.geom}}*
";
    let (_file, job) = test_job(template);

    Orca.write_input(&job, Procedure::Opt);
    let opt = read_to_string(Orca.infile(&job)).unwrap();
    assert_snapshot!(opt, @r"
    ! B3LYP def2-SVP VeryTightSCF Opt

    * xyz -1 1
    O 0.000000000000 -0.716033150000 0.000000000000
    H 0.000000000000 -0.142002980000 0.778448040000
    H -0.000000000000 -0.142002980000 -0.778448040000
    *
    ");

    // {{.procedure}} becomes nothing for a single point and Freq for a
    // frequency run, as it always did
    Orca.write_input(&job, Procedure::SinglePt);
    let single_point = read_to_string(Orca.infile(&job)).unwrap();
    assert_eq!(single_point, opt.replacen("SCF Opt\n", "SCF \n", 1));

    Orca.write_input(&job, Procedure::Freq);
    let freq = read_to_string(Orca.infile(&job)).unwrap();
    assert_eq!(freq, opt.replacen("SCF Opt\n", "SCF Freq\n", 1));
}

/// Optimization and frequency keywords in the template only apply to the
/// optimization, so the frequencies run after it and the single points stay
/// single points. {{.geom}} can be on its own line.
#[test]
fn opt_freq_only_for_the_optimization() {
    let template = "! B3LYP def2-SVP VeryTightSCF
! TightOpt Freq # check the minimum
%pal nprocs 4 end
* xyz {{.charge}} 1
{{.geom}}
*
";
    let (_file, job) = test_job(template);

    Orca.write_input(&job, Procedure::Opt);
    assert_snapshot!(read_to_string(Orca.infile(&job)).unwrap(), @r"
    ! B3LYP def2-SVP VeryTightSCF
    ! TightOpt Freq # check the minimum
    %pal nprocs 4 end
    * xyz -1 1
    O 0.000000000000 -0.716033150000 0.000000000000
    H 0.000000000000 -0.142002980000 0.778448040000
    H -0.000000000000 -0.142002980000 -0.778448040000
    *
    ");

    Orca.write_input(&job, Procedure::SinglePt);
    assert_snapshot!(read_to_string(Orca.infile(&job)).unwrap(), @r"
    ! B3LYP def2-SVP VeryTightSCF
    %pal nprocs 4 end
    * xyz -1 1
    O 0.000000000000 -0.716033150000 0.000000000000
    H 0.000000000000 -0.142002980000 0.778448040000
    H -0.000000000000 -0.142002980000 -0.778448040000
    *
    ");

    Orca.write_input(&job, Procedure::Freq);
    let got = read_to_string(Orca.infile(&job)).unwrap();
    assert!(got.contains("! Freq # check the minimum"), "{got}");
    assert!(!got.contains("TightOpt"), "{got}");
}

/// Keywords sharing a line with others are removed one by one, in any case.
#[test]
fn keywords_on_one_line() {
    let template = "! b3lyp opt def2-svp numfreq tightscf\n{{.geom}}";
    let (_file, job) = test_job(template);
    Orca.write_input(&job, Procedure::SinglePt);
    let got = read_to_string(Orca.infile(&job)).unwrap();
    assert!(got.starts_with("! b3lyp def2-svp tightscf\n"), "{got}");
    Orca.write_input(&job, Procedure::Opt);
    let got = read_to_string(Orca.infile(&job)).unwrap();
    assert!(
        got.starts_with("! b3lyp opt def2-svp numfreq tightscf\n"),
        "{got}"
    );
}

#[test]
fn read_single_point_output() {
    let got = Orca.read_output("testfiles/orca/single").unwrap();
    assert_debug_snapshot!(got, @r"
    ProgramResult {
        energy: -385.369335800098,
        cart_geom: Some(
            [
                Atom {
                    atomic_number: 6,
                    x: -0.02274,
                    y: -0.007134,
                    z: -0.0,
                    weight: None,
                },
                Atom {
                    atomic_number: 1,
                    x: -0.0154,
                    y: -1.0799,
                    z: 0.0,
                    weight: None,
                },
            ],
        ),
        time: 48.811,
    }
    ");
}

#[test]
fn read_optimization_output_uses_final_energy_and_geometry() {
    let got = Orca.read_output("testfiles/orca/opt").unwrap();
    assert_debug_snapshot!(got, @r"
    ProgramResult {
        energy: -385.369299609594,
        cart_geom: Some(
            [
                Atom {
                    atomic_number: 6,
                    x: -0.022683,
                    y: -0.007064,
                    z: 0.0,
                    weight: None,
                },
                Atom {
                    atomic_number: 1,
                    x: -0.015291,
                    y: -1.079747,
                    z: 0.0,
                    weight: None,
                },
            ],
        ),
        time: 610.813,
    }
    ");
}

#[test]
fn rejects_failed_optimization_despite_normal_termination() {
    let got = Orca.read_output("testfiles/orca/failed_opt");
    assert!(matches!(got, Err(ProgramError::ErrorInOutput(_))));
}

#[test]
fn rejects_known_fatal_errors() {
    for output in [
        "INPUT ERROR\nUNRECOGNIZED KEYWORD",
        "Error (ORCA_MAIN): ... aborting the run",
        "ORCA finished by error termination",
    ] {
        assert!(matches!(
            parse_output(output, "error.out"),
            Err(ProgramError::ErrorInOutput(_))
        ));
    }
}

#[test]
fn does_not_accept_energy_before_termination() {
    let got = parse_output(
        "FINAL SINGLE POINT ENERGY      -385.369335800098\n",
        "unfinished.out",
    );
    assert!(matches!(got, Err(ProgramError::EnergyNotFound(_))));
}

#[test]
fn pbqff_energy_overrides_standard_energy() {
    let got = parse_output(
        "FINAL SINGLE POINT ENERGY (Solute-CPCM) -100.0
PBQFF = -101.25
****ORCA TERMINATED NORMALLY****
TOTAL RUN TIME: 0 days 0 hours 0 minutes 1 seconds 0 msec
",
        "compound.out",
    )
    .unwrap();
    assert_eq!(got.energy, -101.25);
}

/// After an optimization followed by (numerical) frequencies, the geometry
/// and energy are the ones at the stationary point, not those of the last
/// displaced geometry of the frequency calculation.
#[test]
fn read_opt_freq_output_uses_stationary_point() {
    let got = Orca.read_output("testfiles/orca/opt_freq").unwrap();
    let want = Orca.read_output("testfiles/orca/opt").unwrap();
    assert_eq!(got.energy, want.energy);
    assert_eq!(got.cart_geom, want.cart_geom);
    assert_eq!(got.time, 723.117);
    let contents = read_to_string("testfiles/orca/opt_freq.out").unwrap();
    assert_eq!(imaginary_modes(&contents), 1);
}
