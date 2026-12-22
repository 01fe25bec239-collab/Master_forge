use super::Observation;
use mf_wire::record::Control;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Host {
    Mac,
    Linux,
    Windows,
    Other,
}
impl Host {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Mac
        } else if cfg!(target_os = "linux") {
            Self::Linux
        } else if cfg!(target_os = "windows") {
            Self::Windows
        } else {
            Self::Other
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    Builtin,
    Process,
    Wasm,
    Sandbox,
    Container,
    Vm,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// Pin from the trusted package registry, independent of the assignment.
    Owned([u8; 32]),
    Foreign,
}
#[derive(Clone, Debug)]
pub struct PlacementRequest {
    pub tier: Tier,
    pub origin: Origin,
    pub needs: Vec<Control>,
}
#[derive(Debug)]
pub struct Placed {
    pub(super) request: PlacementRequest,
    pub boundary: &'static str,
    pub evidence: Vec<Row>,
}
impl Placed {
    pub fn class(&self) -> Tier {
        self.request.tier
    }
}
#[derive(Debug)]
pub struct Refused {
    pub eligible: Vec<Tier>,
    pub unavailable: Tier,
    pub required: Vec<Control>,
    pub missing: Vec<Control>,
    pub reason: &'static str,
}
#[derive(Debug)]
pub struct Row {
    pub control: Control,
    pub needed: bool,
    /// This system can offer a mechanism for the control, as far as its kind
    /// and version tell.
    pub candidate: bool,
    /// The mechanism was seen or seen to be missing on this computer.
    pub observed: Option<bool>,
    /// A named test passed on this system. Only this column opens a route.
    pub tested: bool,
    pub test: Option<&'static str>,
}

/// Neither a candidate nor an observed mechanism qualifies a route.
pub fn table(host: Host, tier: Tier, needs: &[Control], seen: &Observation) -> Vec<Row> {
    use Control::*;
    [
        TreeStop,
        HardMemory,
        WallTime,
        CpuTime,
        ProcessCount,
        Disk,
        OutputSize,
        NoNetwork,
        FileScope,
        HandleScope,
        EmptyEnvironment,
    ]
    .into_iter()
    .map(|control| {
        let base = matches!(
            control,
            WallTime | OutputSize | HandleScope | EmptyEnvironment
        );
        let candidate = tier == Tier::Process
            && seen.offered.get(&control) != Some(&false)
            && match host {
                Host::Mac => base,
                Host::Linux => {
                    base || matches!(
                        control,
                        TreeStop | HardMemory | CpuTime | ProcessCount | NoNetwork | FileScope
                    )
                }
                Host::Windows => {
                    base || matches!(
                        control,
                        TreeStop | HardMemory | CpuTime | ProcessCount | FileScope
                    )
                }
                Host::Other => false,
            };
        let test = match (host, tier, control) {
            (Host::Mac, Tier::Process, WallTime | OutputSize) => {
                Some("supervisor_jobs::live_job_controls")
            }
            (Host::Mac, Tier::Process, HandleScope | EmptyEnvironment) => {
                Some("tree::tests::environment_and_handles")
            }
            _ => None,
        };
        Row {
            control,
            needed: needs.contains(&control) || (base && tier == Tier::Process),
            candidate,
            observed: seen.controls.get(&control).copied(),
            tested: candidate && test.is_some(),
            test,
        }
    })
    .collect()
}
pub fn place(request: PlacementRequest) -> Result<Placed, Refused> {
    let tier = request.tier;
    let host = Host::current();
    let evidence = table(host, tier, &request.needs, &Observation::default());
    let mut required = Vec::new();
    let mut missing = Vec::new();
    for row in &evidence {
        if row.needed {
            required.push(row.control);
            if !row.candidate || !row.tested {
                missing.push(row.control)
            }
        }
    }
    if request.needs.contains(&Control::Unspecified) {
        missing.push(Control::Unspecified)
    }
    let foreign = request.origin == Origin::Foreign;
    let reason = if foreign {
        "Foreign code is unavailable"
    } else if host != Host::Mac {
        "Device tests required"
    } else if !missing.is_empty() {
        "Required controls unavailable"
    } else {
        match tier {
            Tier::Builtin | Tier::Process => {
                return Ok(Placed {
                    request,
                    boundary: if tier == Tier::Process {
                        "Private session, same user, advisory watchdog"
                    } else {
                        "Reviewed built-in code"
                    },
                    evidence,
                });
            }
            Tier::Wasm => "No runtime installed",
            Tier::Sandbox => "Signed and tested helper required",
            Tier::Container | Tier::Vm => "No approved runtime",
        }
    };
    Err(Refused {
        eligible: if foreign { vec![] } else { vec![tier] },
        unavailable: tier,
        required,
        missing,
        reason,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn routes() {
        for tier in [
            Tier::Builtin,
            Tier::Process,
            Tier::Wasm,
            Tier::Sandbox,
            Tier::Container,
            Tier::Vm,
        ] {
            let request = PlacementRequest {
                tier,
                origin: Origin::Owned([1; 32]),
                needs: vec![],
            };
            assert_eq!(
                place(request.clone()).is_ok(),
                cfg!(target_os = "macos") && matches!(tier, Tier::Builtin | Tier::Process)
            );
            assert!(
                place(PlacementRequest {
                    origin: Origin::Foreign,
                    ..request.clone()
                })
                .is_err()
            );
            for c in [
                Control::TreeStop,
                Control::HardMemory,
                Control::NoNetwork,
                Control::FileScope,
                Control::ProcessCount,
                Control::Disk,
                Control::CpuTime,
            ] {
                let err = place(PlacementRequest {
                    needs: vec![c],
                    ..request.clone()
                })
                .unwrap_err();
                assert!(err.missing.contains(&c));
            }
            for host in [Host::Linux, Host::Windows] {
                assert!(
                    table(host, tier, &[], &Observation::default())
                        .iter()
                        .all(|row| !row.tested)
                );
            }
            println!(
                "{tier:?} {:?}",
                table(Host::current(), tier, &[], &Observation::current())
            );
        }
    }
}
