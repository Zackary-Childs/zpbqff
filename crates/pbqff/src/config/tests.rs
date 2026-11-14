use insta::{assert_debug_snapshot, with_settings};
use test_case::test_case;

use super::*;

#[test_case("testfiles/test.toml" ; "basic sic")]
#[test_case("testfiles/cart.toml" ; "basic cart")]
#[test_case("testfiles/normal.toml" ; "basic norm")]
#[test_case("testfiles/path.toml" ; "path templates")]
fn load_config(path: &str) {
    with_settings!({ snapshot_suffix => path }, {
        assert_debug_snapshot!(Config::load(path));
    });
}

#[test]
fn resolves_bundled_queue_templates() {
    use psqs::queue::templates;

    let cases = [
        (Queue::Pbs, Program::Mopac, templates::PBS_MOPAC),
        (Queue::Pbs, Program::Molpro, templates::PBS_MOLPRO),
        (Queue::Pbs, Program::DFTBPlus, templates::PBS_DFTBPLUS),
        (Queue::Pbs, Program::Cfour, templates::PBS_CFOUR),
        (Queue::Pbs, Program::Orca, templates::PBS_ORCA),
        (Queue::Pbs, Program::Psi4, templates::PBS_PSI4),
        (Queue::Slurm, Program::Mopac, templates::SLURM_MOPAC),
        (Queue::Slurm, Program::Molpro, templates::SLURM_MOLPRO),
        (Queue::Slurm, Program::DFTBPlus, templates::SLURM_DFTBPLUS),
        (Queue::Slurm, Program::Cfour, templates::SLURM_CFOUR),
        (Queue::Slurm, Program::Orca, templates::SLURM_ORCA),
        (Queue::Slurm, Program::Psi4, templates::SLURM_PSI4),
        (Queue::Local, Program::Mopac, templates::LOCAL_MOPAC),
        (Queue::Local, Program::Molpro, templates::LOCAL_MOLPRO),
        (Queue::Local, Program::DFTBPlus, templates::LOCAL_DFTBPLUS),
        (Queue::Local, Program::Cfour, templates::LOCAL_CFOUR),
        (Queue::Local, Program::Orca, templates::LOCAL_ORCA),
        (Queue::Local, Program::Psi4, templates::LOCAL_PSI4),
    ];

    for (queue, program, expected) in cases {
        let config = Config {
            queue,
            program,
            ..Config::default()
        };
        assert_eq!(config.resolved_queue_template(), expected);
    }
}

#[test]
fn explicit_queue_template_takes_precedence() {
    let config = Config {
        queue_template: Some("explicit template".to_owned()),
        ..Config::default()
    };

    assert_eq!(config.resolved_queue_template(), "explicit template");
}

/// the smallest input file pbqff accepts for `queue` and `template`, with
/// `extra` appended
fn minimal(queue: &str, template: &str, extra: &str) -> Result<Config, String> {
    let input = format!(
        r#"
geometry = """
O
H 1 OH
H 1 OH 2 HOH

OH = 1.0
HOH = 109.5
"""
coord_type = "norm"
program = "mopac"
queue = "{queue}"
template = "{template}"
{extra}
"#
    );
    toml::from_str::<Config>(&input).map_err(|e| e.to_string())
}

const PM6: &str = "PM6 THREADS=1";

#[test]
fn routine_keys_have_defaults() {
    let c = minimal("slurm", PM6, "").unwrap();
    assert!(c.optimize);
    assert_eq!(c.charge, 0);
    assert_eq!(c.multiplicity, 1);
    assert_eq!(c.step_size, 0.005);
    assert_eq!(c.sleep_int, 60);
    assert_eq!(c.job_limit, 1024);
    assert_eq!(c.chunk_size, 1);
    assert_eq!(c.check_int, 0);
    assert!(!c.findiff);
}

#[test]
fn local_queue_polls_every_second() {
    let c = minimal("local", PM6, "").unwrap();
    assert_eq!(c.sleep_int, 1);
    let c = minimal("local", PM6, "sleep_int = 5").unwrap();
    assert_eq!(c.sleep_int, 5);
}

#[test]
fn weights_must_match_atom_count() {
    assert!(
        minimal("pbs", PM6, "weights = [15.99491, 1.00783, 1.00783]").is_ok()
    );
    let err = minimal("pbs", PM6, "weights = [15.99491, 1.00783]").unwrap_err();
    assert!(err.contains("weights has 2 entries"), "{err}");
    assert!(err.contains("3 atoms"), "{err}");
}

#[test]
fn multiplicity_is_spliced_into_template() {
    let c = minimal(
        "slurm",
        "TRIPLET UHF spin={{.spin}} mult={{.mult}}",
        "multiplicity = 3",
    )
    .unwrap();
    assert_eq!(c.multiplicity, 3);
    assert_eq!(c.template, "TRIPLET UHF spin=2 mult=3");
    assert_eq!(c.hybrid_template, c.template);
}

#[test]
fn unused_multiplicity_is_an_error() {
    let err = minimal("slurm", PM6, "multiplicity = 2").unwrap_err();
    assert!(
        err.contains("MOPAC template has no spin-state keyword"),
        "{err}"
    );
    assert!(minimal("slurm", "DOUBLET UHF PM6", "multiplicity = 2").is_ok());
}

#[test]
fn job_limit_below_chunk_size_is_an_error() {
    let c = minimal("slurm", PM6, "job_limit = 1\nchunk_size = 4").unwrap();
    assert!(c.validate().is_err());
}

#[test]
fn unknown_keys_are_named() {
    let err = minimal("slurm", PM6, "weight = [1.0, 1.0, 1.0]").unwrap_err();
    assert!(err.contains("unknown field `weight`"), "{err}");
}

/// a minimal ORCA input with the geometry and template given
fn orca(geometry: &str, template: &str) -> Result<Config, String> {
    let input = format!(
        r#"
geometry = """
{geometry}
"""
coord_type = "norm"
program = "orca"
queue = "local"
template = """
{template}
"""
"#
    );
    toml::from_str::<Config>(&input).map_err(|e| e.to_string())
}

const WATER_XYZ: &str = "O 0.0 0.0 -0.066
H 0.0 0.757 0.524
H 0.0 -0.757 0.524";

const ORCA_TEMPLATE: &str = "! B3LYP def2-SVP VeryTightSCF Opt Freq
* xyz {{.charge}} 1
{{.geom}}
*";

#[test]
fn orca_inputs_are_checked() {
    // no {{.procedure}} needed
    assert!(orca(WATER_XYZ, ORCA_TEMPLATE).is_ok());

    let zmat = "O\nH 1 OH\nH 1 OH 2 HOH\n\nOH = 1.0\nHOH = 109.5";
    let err = orca(zmat, ORCA_TEMPLATE).unwrap_err();
    assert!(err.contains("Cartesian (XYZ)"), "{err}");

    let err = orca(WATER_XYZ, "! B3LYP def2-SVP\n* xyz 0 1\n*").unwrap_err();
    assert!(err.contains("has no {{.geom}}"), "{err}");
}

/// a minimal Psi4 input with the geometry, template and extra keys given
fn psi4(geometry: &str, template: &str, extra: &str) -> Result<Config, String> {
    let input = format!(
        r#"
geometry = """
{geometry}
"""
coord_type = "norm"
program = "psi4"
queue = "slurm"
{extra}
template = """
{template}
"""
"#
    );
    toml::from_str::<Config>(&input).map_err(|e| e.to_string())
}

const PSI4_TEMPLATE: &str = "memory 4 gb
molecule {
{{.charge}} {{.mult}}
{{.geom}}
}
set {
    basis cc-pvdz
    scf_type df
    e_convergence 10
    d_convergence 10
}
{{.procedure}}('b3lyp')";

#[test]
fn psi4_inputs_are_checked() {
    let ok = psi4(WATER_XYZ, PSI4_TEMPLATE, "").unwrap();
    assert!(!ok.gpu);
    assert!(psi4(WATER_XYZ, PSI4_TEMPLATE, "gpu = true").is_ok());

    let check = |geometry: &str, template: &str, extra: &str, want: &str| {
        let err = psi4(geometry, template, extra).unwrap_err();
        assert!(err.contains(want), "{err}");
    };
    let zmat = "O\nH 1 OH\nH 1 OH 2 HOH\n\nOH = 1.0\nHOH = 109.5";
    check(zmat, PSI4_TEMPLATE, "", "Cartesian (XYZ)");
    check(
        WATER_XYZ,
        &PSI4_TEMPLATE.replace("{{.geom}}", "O 0 0 0"),
        "",
        "has no {{.geom}}",
    );
    check(
        WATER_XYZ,
        &PSI4_TEMPLATE.replace("{{.procedure}}", "energy"),
        "",
        "has no {{.procedure}}",
    );
    // a calculation of its own would run at every point
    check(
        WATER_XYZ,
        &format!("{PSI4_TEMPLATE}\nfrequencies('b3lyp')"),
        "",
        "calls frequencies(",
    );
    // but not in a comment
    assert!(
        psi4(
            WATER_XYZ,
            &format!("{PSI4_TEMPLATE}\n# optimize('b3lyp')"),
            ""
        )
        .is_ok()
    );
    check(
        WATER_XYZ,
        &PSI4_TEMPLATE.replace("{{.geom}}", "units bohr\n{{.geom}}"),
        "",
        "units to bohr",
    );
    // pbqff turns cuEST on and off
    let cuest =
        PSI4_TEMPLATE.replace("scf_type df", "scf_type df\n    use_cuest true");
    check(WATER_XYZ, &cuest, "gpu = true", "sets use_cuest");
    let mixed = PSI4_TEMPLATE
        .replace("scf_type df", "scf_type df\n    cuest_mixed_precision true");
    check(WATER_XYZ, &mixed, "", "gpu = false");
    assert!(psi4(WATER_XYZ, &mixed, "gpu = true").is_ok());
    // cuEST needs density fitting
    let pk = PSI4_TEMPLATE.replace("scf_type df", "scf_type pk");
    assert!(psi4(WATER_XYZ, &pk, "").is_ok());
    check(WATER_XYZ, &pk, "gpu = true", "density fitting");
    // the GPU is Psi4's
    let err = minimal("slurm", PM6, "gpu = true").unwrap_err();
    assert!(err.contains("needs program = \"psi4\""), "{err}");
}

#[test]
fn psi4_gpu_queue_templates() {
    use psqs::queue::templates;
    let config =
        |gpu, queue_template: Option<&str>, gpu_template: Option<&str>| {
            Config {
                program: Program::Psi4,
                queue: Queue::Slurm,
                gpu,
                queue_template: queue_template.map(str::to_owned),
                gpu_queue_template: gpu_template.map(str::to_owned),
                ..Config::default()
            }
            .resolved_queue_template()
        };
    assert_eq!(config(false, None, None), templates::SLURM_PSI4);
    assert_eq!(config(true, None, None), templates::SLURM_PSI4_GPU);
    // one input file with both templates switches with gpu alone
    assert_eq!(config(false, Some("cpu"), Some("gpu")), "cpu");
    assert_eq!(config(true, Some("cpu"), Some("gpu")), "gpu");
    // without a gpu_queue_template, the queue_template is used either way
    assert_eq!(config(true, Some("cpu"), None), "cpu");
}

#[test]
fn geom_opt_fail_continue_is_psi4_only() {
    let ok = psi4(WATER_XYZ, PSI4_TEMPLATE, "geom_opt_fail_continue = true")
        .unwrap();
    assert!(ok.geom_opt_fail_continue);
    assert!(
        !psi4(WATER_XYZ, PSI4_TEMPLATE, "")
            .unwrap()
            .geom_opt_fail_continue
    );
    let err =
        minimal("slurm", PM6, "geom_opt_fail_continue = true").unwrap_err();
    assert!(err.contains("needs program = \"psi4\""), "{err}");
    assert!(err.contains("optimize = false"), "{err}");
}
