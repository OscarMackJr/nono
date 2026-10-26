//! Phase 126.1 plan 12: end-to-end proofs of REQ-END-18..25 and the sentinel
//! property (REQ-END-10).
//!
//! These tests compose the REAL pieces: the real [`AgentKeyClient`] against the
//! scripted in-process popeye stub (D-11), the real `prepare_agent_launch`
//! orchestration (mint, session directory, revoke guard), the real session
//! proxy started through `start_session_proxy`, the real attestation gate with
//! a real suspended job-contained child, real files with real protected DACLs,
//! and the real `build_child_env_from`. Only the clock offset, the sink
//! directory and the popeye endpoint are test-supplied.
//!
//! The module is a child of `launch` (see the `#[path]` declaration there) so
//! it can call the private gate directly.
//!
//! Hermeticity: every service FQDN is under `.invalid` (RFC 6761), so no
//! request ever leaves the machine; the upstream leg is NOT exercised here
//! (the proxy crate proves injection against a loopback TLS upstream, see the
//! plan 12 SUMMARY for what this module therefore does not claim).
//!
//! Token arm (plan 22, B-IN-05 (e)): the gate tests below run with a `Null`
//! token arm (`Some(Null)`) because a real WriteRestricted child needs the live
//! path. Production cannot reach the gate on `Null` for an agent session:
//! `resolve_spawn_arm` (plan 18) refuses every arm except `WriteRestricted`
//! before any token or process exists. The WriteRestricted arm itself is
//! proven by the ignored live probe `agent_files_acl_live` (and
//! `agent_user_key_keyring_live`), which spawn a real child through
//! `execute_direct` -> `spawn_windows_child`.

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod e2e {
    use super::super::attestation_gate_tests::{
        fully_applied_layers, spawn_suspended_cmd, spawn_suspended_cmd_write_restricted,
    };
    use super::super::*;
    use crate::agent_session_files::{check_record_dacls, SessionDir};
    use crate::exec_strategy::agent_session::{
        mint_for_test, prepare_agent_launch, start_session_proxy, AgentLaunchSteps, MintedSession,
        PreparedAgentLaunch, RefusalEmitter,
    };
    use crate::launch_runtime::{NetworkIntent, ProxyLaunchOptions};
    use crate::profile::agent::{validate_agent_config, AgentConfig, AgentLaunchRequest};
    use crate::profile::AllowDomainEntry;
    use crate::proxy_runtime::ActiveProxyRuntime;
    use nono_proxy::agent_key::{AgentKeyClient, KeyMaterial};
    use nono_proxy::popeye_stub::{PopeyeStub, StubMode, SENTINEL_AGENT_KEY, SENTINEL_USER_KEY};
    use nono_proxy::session_route::SessionRouteSpec;
    use std::collections::BTreeMap;
    use std::io::{Read, Write};
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::Duration;
    use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
    use zeroize::Zeroizing;

    const AGENT_SCHEMA: &str = include_str!("../../tests/fixtures/agent-record.schema.json");
    const USER_KEY_VAR: &str = "NONO_TEST_AGENT_USER_KEY_126_1";
    const HOMETOWN_FQDN: &str = "hometown.nono-e2e.invalid";
    const GATEWAY_FQDN: &str = "gateway.nono-e2e.invalid";
    const OTHER_FQDN: &str = "other.nono-e2e.invalid";
    const CHILD_SID: &str = "S-1-5-117-12-22-33-44";
    /// The WriteRestricted arm's synthetic per-session restricting SID for
    /// the gate-driven runs.
    const E2E_RESTRICTING_SID: &str = "S-1-5-117-126-18-12-1";

    fn real_now() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    // ---------------------------------------------------------------------------
    // Stub on its own thread (mint_with_client blocks the calling thread)
    // ---------------------------------------------------------------------------

    struct StubGuard {
        stub: PopeyeStub,
        _stop: mpsc::Sender<()>,
    }

    impl std::ops::Deref for StubGuard {
        type Target = PopeyeStub;
        fn deref(&self) -> &PopeyeStub {
            &self.stub
        }
    }

    fn spawn_stub(mode: StubMode) -> StubGuard {
        let (tx, rx) = mpsc::channel();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let s = PopeyeStub::spawn(mode).await;
                tx.send(s).unwrap();
                while matches!(stop_rx.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            });
        });
        StubGuard {
            stub: rx.recv().unwrap(),
            _stop: stop_tx,
        }
    }

    fn client_for(stub: &PopeyeStub) -> Arc<AgentKeyClient> {
        Arc::new(
            AgentKeyClient::new(
                stub.base_url.clone(),
                Zeroizing::new(SENTINEL_USER_KEY.to_string()),
            )
            .unwrap()
            .with_extra_root(stub.cert_der.clone())
            .with_timeouts(Duration::from_millis(1500), Duration::from_millis(1500)),
        )
    }

    fn launch_req(ttl: u64, inject: &[&str]) -> AgentLaunchRequest {
        let cfg = AgentConfig {
            agent_id: "liam".into(),
            purpose_source: "launch_arg".into(),
            key_ttl_seconds: ttl,
            inject_on: inject.iter().map(|s| s.to_string()).collect(),
            services: BTreeMap::from([
                ("gateway".to_string(), GATEWAY_FQDN.to_string()),
                ("hometown".to_string(), HOMETOWN_FQDN.to_string()),
            ]),
            user_key: format!("env://{USER_KEY_VAR}"),
            profile_version: 1,
        };
        AgentLaunchRequest::new(validate_agent_config(&cfg).unwrap(), "servicing").unwrap()
    }

    // ---------------------------------------------------------------------------
    // The launch harness (real steps, test sink + test popeye endpoint)
    // ---------------------------------------------------------------------------

    struct E2eSteps {
        log: Vec<&'static str>,
        sink: tempfile::TempDir,
        client: Arc<AgentKeyClient>,
        caps: crate::validated_caps::ValidatedCaps,
        network: NetworkIntent,
        clock_skew_secs: u64,
        session_id: String,
        /// Plan 20: make `start_proxy` fail after a good mint (B-WR-05).
        fail_proxy: bool,
    }

    impl E2eSteps {
        fn new(stub: &PopeyeStub, hosts: &[&str], session_id: &str) -> Self {
            Self {
                log: Vec::new(),
                sink: tempfile::tempdir().unwrap(),
                client: client_for(stub),
                caps: crate::validated_caps::validated_for_test(nono::CapabilitySet::new()),
                network: NetworkIntent::ProxyFiltered(Box::new(ProxyLaunchOptions {
                    active: true,
                    allow_domain: hosts
                        .iter()
                        .map(|h| AllowDomainEntry::Plain((*h).to_string()))
                        .collect(),
                    ..ProxyLaunchOptions::default()
                })),
                clock_skew_secs: 0,
                session_id: session_id.to_string(),
                fail_proxy: false,
            }
        }

        fn allowed(&self) -> Vec<String> {
            crate::proxy_runtime::resolve_allowed_hosts(&self.network).unwrap()
        }

        fn sink_path(&self) -> std::path::PathBuf {
            self.sink.path().to_path_buf()
        }
    }

    impl AgentLaunchSteps for E2eSteps {
        fn create_session_dir(&mut self, session_id: &str) -> nono::Result<SessionDir> {
            self.log.push("dir");
            SessionDir::create_in(self.sink.path(), session_id)
        }

        fn mint(&mut self, req: &AgentLaunchRequest) -> nono::Result<MintedSession> {
            self.log.push("mint");
            let skew = self.clock_skew_secs;
            mint_for_test(&self.client, req, move || real_now() + skew)
        }

        fn start_proxy(
            &mut self,
            key: KeyMaterial,
            expires_at_unix: u64,
            user_key_digest: &crate::exec_strategy::agent_session::UserKeyDigest,
            routes: Vec<SessionRouteSpec>,
        ) -> nono::Result<ActiveProxyRuntime> {
            self.log.push("proxy");
            if self.fail_proxy {
                return Err(nono::NonoError::SandboxInit(
                    "e2e: session proxy start refused".to_string(),
                ));
            }
            start_session_proxy(
                &mut self.caps,
                &self.network,
                key,
                expires_at_unix,
                user_key_digest,
                routes,
            )
        }

        fn emit_refusal(&mut self, session_id: &str, dir: Option<&SessionDir>) {
            self.log.push("refusal");
            // The real producer, pointed at the test sink instead of the machine
            // sink (the only substitution).
            emit_unspawned_refusal_receipt_in(self.sink.path(), session_id, dir);
        }

        fn refusal_emitter(&self) -> RefusalEmitter {
            // The real post-mint producer, pointed at the test sink.
            let sink = self.sink.path().to_path_buf();
            Box::new(move |session_id, dir, pid| {
                emit_unspawned_refusal_receipt_after_mint_in(&sink, session_id, Some(dir), pid);
            })
        }
    }

    // Field order is drop order: the prepared launch (and the record hold its
    // context may carry, plan 19) drops before the sink tempdir in `steps`.
    struct Run {
        outcome: nono::Result<PreparedAgentLaunch>,
        stub: StubGuard,
        steps: E2eSteps,
    }

    fn start_run(mode: StubMode, sid: &str, ttl: u64, inject: &[&str], skew: u64) -> Run {
        let stub = spawn_stub(mode);
        let mut steps = E2eSteps::new(&stub, &[HOMETOWN_FQDN, GATEWAY_FQDN, OTHER_FQDN], sid);
        steps.clock_skew_secs = skew;
        let allowed = steps.allowed();
        let outcome = prepare_agent_launch(&mut steps, &launch_req(ttl, inject), sid, &allowed);
        Run {
            stub,
            steps,
            outcome,
        }
    }

    fn ok_run(mode: StubMode, sid: &str) -> Run {
        let run = start_run(mode, sid, 3600, &["hometown"], 0);
        assert!(run.outcome.is_ok(), "{:?}", run.outcome.as_ref().err());
        run
    }

    fn prepared(run: &Run) -> &PreparedAgentLaunch {
        run.outcome.as_ref().unwrap()
    }

    /// Drive the REAL gate for the prepared agent session against a real
    /// suspended, job-contained child. The sink is the run's own tempdir.
    fn run_gate(run: &Run, child_read_sids: Vec<String>) -> nono::Result<()> {
        let p = prepared(run);
        // Phase 126.1 plan 18: an agent session runs only on the measured
        // WriteRestricted arm (`AGENT_SESSION_MEASURED_ARMS`); the gate is
        // driven on that arm with a child that really carries the token.
        let child = spawn_suspended_cmd_write_restricted(E2E_RESTRICTING_SID);
        let job: HANDLE = unsafe {
            // SAFETY: CreateJobObjectW with a null name and null attributes.
            CreateJobObjectW(std::ptr::null(), std::ptr::null())
        };
        assert!(!job.is_null(), "CreateJobObjectW failed");
        // SAFETY: both handles are owned by this test.
        assert_ne!(unsafe { AssignProcessToJobObject(job, child.process) }, 0);
        let gate = AgentGate {
            ctx: &p.context,
            child_read_sids,
            now_unix: real_now(),
        };
        let result = apply_startup_attestation_gate_for_agent_with_sink_dir(
            child.process,
            job,
            layer_registry::EntryPath::DirectCli,
            Some(WindowsTokenArm::WriteRestricted),
            false,
            fully_applied_layers(),
            Some(E2E_RESTRICTING_SID),
            Some(&run.steps.session_id),
            run.steps.sink.path(),
            None,
            Some(&gate),
        );
        unsafe {
            // SAFETY: `job` is a valid HANDLE this test owns.
            CloseHandle(job);
        }
        result
    }

    struct Finished {
        revoked: bool,
        stub: StubGuard,
        steps: E2eSteps,
    }

    /// Stop the proxy and finish the guard (the normal-end trigger), keeping the
    /// stub and the sink alive so callers can inspect them afterwards.
    fn finish_run(run: Run) -> Finished {
        let Run {
            outcome,
            stub,
            steps,
        } = run;
        let p = outcome.unwrap();
        if let Some(h) = p.proxy.handle.as_ref() {
            h.shutdown();
        }
        let revoked = p.guard.finish(0);
        Finished {
            revoked,
            stub,
            steps,
        }
    }

    fn shutdown_and_finish(run: Run) -> bool {
        finish_run(run).revoked
    }

    fn read_receipt(path: &Path) -> nono::EnforcementReceipt {
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    fn agent_row(r: &nono::EnforcementReceipt) -> nono::LayerAttestationStatus {
        r.layers
            .iter()
            .find(|l| l.id == nono::LayerId::AgentKeyInjection)
            .unwrap()
            .status
    }

    fn chain_last(sink: &Path, sid: &str) -> serde_json::Value {
        let text = std::fs::read_to_string(sink.join(format!("{sid}.jsonl"))).unwrap();
        serde_json::from_str(text.lines().next_back().unwrap()).unwrap()
    }

    // ---------------------------------------------------------------------------
    // Raw HTTP to the proxy (blocking, bounded)
    // ---------------------------------------------------------------------------

    fn raw_http(port: u16, request: &str) -> String {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
        s.write_all(request.as_bytes()).unwrap();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match s.read(&mut chunk) {
                Ok(0) => break,
                Err(e) => {
                    buf.extend_from_slice(format!("[read error: {e}]").as_bytes());
                    break;
                }
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    }

    fn bearer_get(run: &Run, path: &str) -> String {
        let h = prepared(run).proxy.handle.as_ref().unwrap();
        raw_http(
        h.port,
        &format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
            *h.token
        ),
    )
    }

    fn basic(token: &str) -> String {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(format!("nono:{token}"))
    }

    // ---------------------------------------------------------------------------
    // The child environment block built by the REAL builder
    // ---------------------------------------------------------------------------

    /// Inherited environment that includes the user-key variable (so the scrub is
    /// exercised) and an unrelated variable.
    fn inherited_with_user_key() -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
        vec![
            (USER_KEY_VAR.into(), SENTINEL_USER_KEY.into()),
            ("NONO_RECEIPT_PATH".into(), "C:\\spoof\\r.json".into()),
            ("UNRELATED_E2E_VAR".into(), "kept".into()),
        ]
    }

    fn child_env_for(p: &PreparedAgentLaunch, agent: bool) -> Vec<(String, String)> {
        let command: Vec<std::ffi::OsString> = vec!["cmd.exe".into(), "/c".into(), "exit".into()];
        let program = std::path::PathBuf::from("cmd.exe");
        let caps = nono::CapabilitySet::new();
        let cwd = std::env::temp_dir();
        let mut owned: Vec<(String, String)> = p.proxy.env_vars.clone();
        owned.extend(p.record_env.iter().cloned());
        let config = ExecConfig {
            command: &command,
            resolved_program: &program,
            caps: &caps,
            env_vars: owned
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect(),
            cap_file: None,
            current_dir: &cwd,
            session_sid: None,
            app_container_name: None,
            package_sid: None,
            interactive_shell: false,
            session_token: None,
            cap_pipe_rendezvous_path: None,
            allowed_env_vars: None,
            denied_env_vars: None,
            prefers_low_il_broker: false,
            interpreters: Vec::new(),
            agent_session: if agent { Some(p.context.clone()) } else { None },
        };
        build_child_env_from(inherited_with_user_key(), &config).unwrap()
    }

    fn env_get<'a>(env: &'a [(String, String)], name: &str) -> Option<&'a str> {
        env.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    // ===========================================================================
    // REQ-END-18: census row
    // ===========================================================================

    #[test]
    fn agent_key_injection_e2e_confirmed_schema2_with_14_rows() {
        let run = ok_run(StubMode::Normal, "e2e-18-confirmed");
        run_gate(&run, vec![E2E_RESTRICTING_SID.to_string()]).unwrap();
        let r = read_receipt(&prepared(&run).context.paths.receipt);
        assert_eq!(r.schema_version, 2);
        assert_eq!(r.layers.len(), 14);
        assert_eq!(r.outcome, nono::SessionOutcome::Ran);
        assert_eq!(agent_row(&r), nono::LayerAttestationStatus::Confirmed);
        assert!(shutdown_and_finish(run));
    }

    #[test]
    fn agent_key_injection_e2e_mint_failure_is_unconfirmed_refused_pid_zero() {
        let run = start_run(StubMode::Http500, "e2e-18-refused", 3600, &["hometown"], 0);
        assert!(run.outcome.is_err());
        let receipt_path = run
            .steps
            .sink_path()
            .join("e2e-18-refused")
            .join("e2e-18-refused.receipt.json");
        let r = read_receipt(&receipt_path);
        assert_eq!(r.pid, 0);
        assert_eq!(r.outcome, nono::SessionOutcome::Refused);
        assert_eq!(r.schema_version, 2);
        assert_eq!(agent_row(&r), nono::LayerAttestationStatus::Unconfirmed);
        let last = chain_last(&run.steps.sink_path(), "e2e-18-refused");
        assert_eq!(last["receipt"]["outcome"], "Refused");
        assert_eq!(last["receipt"]["pid"], 0);
    }

    #[test]
    fn agent_key_injection_e2e_non_agent_session_is_not_applicable() {
        let child = spawn_suspended_cmd();
        let job: HANDLE = unsafe {
            // SAFETY: CreateJobObjectW with a null name and null attributes.
            CreateJobObjectW(std::ptr::null(), std::ptr::null())
        };
        assert!(!job.is_null());
        assert_ne!(unsafe { AssignProcessToJobObject(job, child.process) }, 0);
        let sink = tempfile::tempdir().unwrap();
        let r = apply_startup_attestation_gate_with_sink_dir(
            child.process,
            job,
            layer_registry::EntryPath::DirectCli,
            Some(WindowsTokenArm::Null),
            false,
            fully_applied_layers(),
            None,
            Some("e2e-18-na"),
            sink.path(),
            None,
        );
        unsafe {
            // SAFETY: `job` is a valid HANDLE this test owns.
            CloseHandle(job);
        }
        r.unwrap();
        let last = chain_last(sink.path(), "e2e-18-na");
        let receipt: nono::EnforcementReceipt =
            serde_json::from_value(last["receipt"].clone()).unwrap();
        assert_eq!(receipt.layers.len(), 14);
        assert_eq!(
            agent_row(&receipt),
            nono::LayerAttestationStatus::NotApplicable
        );
        assert!(!sink.path().join("e2e-18-na").exists(), "no session dir");
    }

    // ===========================================================================
    // REQ-END-19: .agent.json
    // ===========================================================================

    #[test]
    fn agent_record_e2e_values_equal_exchange_response_and_profile() {
        let run = ok_run(StubMode::Normal, "e2e-19-values");
        run_gate(&run, vec![E2E_RESTRICTING_SID.to_string()]).unwrap();
        let p = prepared(&run);
        let value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&p.context.paths.agent).unwrap()).unwrap();
        let schema: serde_json::Value = serde_json::from_str(AGENT_SCHEMA).unwrap();
        let validator = jsonschema::validator_for(&schema).unwrap();
        assert!(validator.is_valid(&value), "schema rejected {value}");
        assert_eq!(value.as_object().unwrap().len(), 11, "11 fields: {value}");
        let rec: nono::AgentSessionRecord = serde_json::from_value(value).unwrap();
        // The stub's first exchange answers key_id ...0001 (exchange counter 1).
        assert_eq!(
            rec.key_id.to_string(),
            "0190f3a0-1b2c-7d4e-8f50-000000000001"
        );
        assert_eq!(rec.agent_id.as_str(), "liam");
        assert_eq!(rec.purpose.as_str(), "servicing");
        assert_eq!(rec.injected_on, vec![nono::ServiceId::Hometown]);
        assert!(!rec.direct_gateway);
        assert_eq!(rec.profile_version, 1);
        // The popeye body carried what the profile said.
        let reqs = run.stub.recorded_requests();
        assert_eq!(reqs[0].body["agent_id"], "liam");
        assert_eq!(reqs[0].body["purpose"], "servicing");
        assert_eq!(reqs[0].body["ttl_seconds"], 3600);
        // session_id equals the receipt's (REQ-END-19).
        let receipt = read_receipt(&p.context.paths.receipt);
        assert_eq!(rec.session_id, receipt.session_id);
        assert_eq!(rec.session_id, "e2e-19-values");
        assert!(shutdown_and_finish(run));
    }

    /// C2 end to end: the port in every `NONO_SERVICE_<NAME>_URL` of the env block
    /// built for the child equals the `proxy_port` READ BACK FROM DISK, and equals
    /// the live proxy port. C1: exact scheme/host/path form, parsed strictly.
    #[test]
    fn agent_record_e2e_c2_env_url_port_equals_record_proxy_port_and_c1_form() {
        let run = ok_run(StubMode::Normal, "e2e-19-c2");
        run_gate(&run, vec![E2E_RESTRICTING_SID.to_string()]).unwrap();
        let p = prepared(&run);
        let rec: nono::AgentSessionRecord =
            serde_json::from_slice(&std::fs::read(&p.context.paths.agent).unwrap()).unwrap();
        let live = p.proxy.handle.as_ref().unwrap().port;
        assert_eq!(rec.proxy_port, live);

        let env = child_env_for(p, true);
        let urls: Vec<&(String, String)> = env
            .iter()
            .filter(|(k, _)| k.starts_with("NONO_SERVICE_") && k.ends_with("_URL"))
            .collect();
        assert_eq!(urls.len(), 1, "exactly the inject_on service: {urls:?}");
        for (name, raw) in urls {
            let u = url::Url::parse(raw).unwrap();
            assert_eq!(u.scheme(), "http", "{name}");
            assert_eq!(
                u.host(),
                Some(url::Host::Ipv4(std::net::Ipv4Addr::new(127, 0, 0, 1))),
                "{name}={raw}"
            );
            assert_eq!(u.port(), Some(rec.proxy_port), "{name}={raw}");
            assert_eq!(u.username(), "");
            assert!(u.password().is_none() && u.query().is_none() && u.fragment().is_none());
            assert_eq!(u.path(), "/svc/hometown");
            assert_eq!(
                raw.as_str(),
                format!("http://127.0.0.1:{}/svc/hometown", rec.proxy_port)
            );
        }
        // REQ-END-25: the contract paths are exactly the context paths.
        // B-IN-04: the child gets the plain drive form of the same paths.
        let receipt = crate::exec_strategy::agent_session::child_visible_path(
            p.context.paths.receipt.to_str().unwrap(),
        );
        let agent = crate::exec_strategy::agent_session::child_visible_path(
            p.context.paths.agent.to_str().unwrap(),
        );
        assert_eq!(env_get(&env, "NONO_RECEIPT_PATH"), Some(receipt.as_str()));
        assert_eq!(
            env_get(&env, "NONO_AGENT_RECORD_PATH"),
            Some(agent.as_str())
        );
        for name in ["NONO_RECEIPT_PATH", "NONO_AGENT_RECORD_PATH"] {
            let v = env_get(&env, name).unwrap();
            assert!(
                !v.starts_with(r"\?\"),
                "agent_record_env_plain_drive_form: {name} must be a plain drive path: {v}"
            );
        }
        assert!(shutdown_and_finish(run));
    }

    #[test]
    fn agent_record_e2e_service_not_in_inject_on_has_no_env_var_and_no_route() {
        let run = ok_run(StubMode::Normal, "e2e-19-noroute");
        let env = child_env_for(prepared(&run), true);
        assert!(env_get(&env, "NONO_SERVICE_HOMETOWN_URL").is_some());
        assert!(
            env_get(&env, "NONO_SERVICE_GATEWAY_URL").is_none(),
            "gateway is a profile service but not in inject_on"
        );
        // Control: the injected service has a route and is answered.
        let injected = bearer_get(&run, "/svc/hometown/x");
        assert!(
            injected.starts_with("HTTP/1.1 "),
            "the injected service must have a route: {injected:?}"
        );
        // A non-injected service has no route: the proxy drops the request with
        // no response and forwards nothing (UnknownService).
        let resp = bearer_get(&run, "/svc/gateway/x");
        assert!(
            resp.is_empty(),
            "a non-injected service has no route and is never answered: {resp:?}"
        );
        assert!(shutdown_and_finish(run));
    }

    #[test]
    fn agent_record_e2e_spoofed_contract_variables_do_not_reach_the_child() {
        let run = ok_run(StubMode::Normal, "e2e-19-spoof");
        let env = child_env_for(prepared(&run), true);
        let own = crate::exec_strategy::agent_session::child_visible_path(
            prepared(&run).context.paths.receipt.to_str().unwrap(),
        );
        assert_eq!(
            env_get(&env, "NONO_RECEIPT_PATH"),
            Some(own.as_str()),
            "the inherited spoof is replaced by nono's own value"
        );
        assert!(env.iter().all(|(_, v)| v != "C:\\spoof\\r.json"));
        assert_eq!(env_get(&env, "UNRELATED_E2E_VAR"), Some("kept"));
        assert!(shutdown_and_finish(run));
    }

    /// Contract facts (a) and (b) for plan 126.1-13, pinned on the env block the
    /// REAL builder produces for an agent session: the ordinary proxy variables
    /// are still set (session token in the userinfo, loopback port), and
    /// `NO_PROXY` is not empty but starts with the loopback seed
    /// `localhost,127.0.0.1`. Prints the variable names and `NO_PROXY` (never the
    /// token) so the contract doc can quote a run.
    #[test]
    fn agent_record_e2e_child_env_keeps_proxy_vars_and_loopback_no_proxy() {
        let run = ok_run(StubMode::Normal, "e2e-19-proxyenv");
        let p = prepared(&run);
        let h = p.proxy.handle.as_ref().unwrap();
        let env = child_env_for(p, true);

        let expected_proxy = format!("http://nono:{}@127.0.0.1:{}", *h.token, h.port);
        for name in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"] {
            assert_eq!(
                env_get(&env, name),
                Some(expected_proxy.as_str()),
                "{name} must be the loopback proxy URL with the session token"
            );
        }
        assert_eq!(env_get(&env, "NONO_PROXY_TOKEN"), Some(h.token.as_str()));
        assert_eq!(env_get(&env, "NODE_USE_ENV_PROXY"), Some("1"));

        let no_proxy = env_get(&env, "NO_PROXY").expect("NO_PROXY is set");
        assert_eq!(env_get(&env, "no_proxy"), Some(no_proxy));
        assert!(
            no_proxy == "localhost,127.0.0.1" || no_proxy.starts_with("localhost,127.0.0.1,"),
            "NO_PROXY must start with the loopback seed: {no_proxy:?}"
        );
        assert!(
            !no_proxy
                .split(',')
                .any(|e| e.eq_ignore_ascii_case(HOMETOWN_FQDN)),
            "an injected FQDN must never be a NO_PROXY bypass: {no_proxy:?}"
        );

        let mut names: Vec<&str> = env
            .iter()
            .map(|(k, _)| k.as_str())
            .filter(|k| {
                k.to_ascii_uppercase().contains("PROXY")
                    || k.starts_with("NONO_")
                    || *k == "NODE_USE_ENV_PROXY"
            })
            .collect();
        names.sort_unstable();
        println!("agent child env proxy/contract names: {names:?}");
        println!("agent child env NO_PROXY={no_proxy:?}");
        assert!(shutdown_and_finish(run));
    }

    // ===========================================================================
    // REQ-END-20: every refusal leaves a Refused receipt and no .agent.json
    // ===========================================================================

    fn assert_e2e_refusal(mode: StubMode, sid: &str, expect_revokes: usize, skew: u64) {
        let run = start_run(mode, sid, 3600, &["hometown"], skew);
        let err = run
            .outcome
            .as_ref()
            .err()
            .expect("the launch must be refused");
        assert!(
            matches!(err, nono::NonoError::LayerAttestationFailed { .. }),
            "{err:?}"
        );
        assert_eq!(run.steps.log, vec!["dir", "mint", "refusal"], "no proxy");
        assert_eq!(run.stub.revoke_calls(), expect_revokes);
        let sink = run.steps.sink_path();
        let receipt_path = sink.join(sid).join(format!("{sid}.receipt.json"));
        let r = read_receipt(&receipt_path);
        assert_eq!(r.pid, 0, "never spawned");
        assert_eq!(r.outcome, nono::SessionOutcome::Refused);
        assert_eq!(agent_row(&r), nono::LayerAttestationStatus::Unconfirmed);
        let last = chain_last(&sink, sid);
        assert_eq!(last["receipt"]["outcome"], "Refused");
        assert!(
            !sink.join(sid).join(format!("{sid}.agent.json")).exists(),
            "REQ-END-20: no agent record for a refused session"
        );
        // The error text never carries either key.
        let text = err.to_string();
        assert!(!text.contains(SENTINEL_USER_KEY) && !text.contains(SENTINEL_AGENT_KEY));
    }

    #[test]
    fn agent_refusal_e2e_http_500() {
        assert_e2e_refusal(StubMode::Http500, "e2e-20-500", 0, 0);
    }

    #[test]
    fn agent_refusal_e2e_timeout() {
        assert_e2e_refusal(StubMode::Timeout, "e2e-20-timeout", 0, 0);
    }

    #[test]
    fn agent_refusal_e2e_redirect() {
        assert_e2e_refusal(StubMode::Redirect, "e2e-20-redirect", 0, 0);
    }

    #[test]
    fn agent_refusal_e2e_user_type_key() {
        assert_e2e_refusal(StubMode::UserTypeKey, "e2e-20-usertype", 0, 0);
    }

    #[test]
    fn agent_refusal_e2e_mismatched_agent_id() {
        assert_e2e_refusal(StubMode::MismatchedAgentId, "e2e-20-agentid", 0, 0);
    }

    #[test]
    fn agent_refusal_e2e_mismatched_purpose() {
        assert_e2e_refusal(StubMode::MismatchedPurpose, "e2e-20-purpose", 0, 0);
    }

    #[test]
    fn agent_refusal_e2e_empty_on_behalf_of() {
        assert_e2e_refusal(StubMode::EmptyOnBehalfOf, "e2e-20-obo-empty", 0, 0);
    }

    #[test]
    fn agent_refusal_e2e_agent_on_behalf_of() {
        assert_e2e_refusal(StubMode::AgentOnBehalfOf, "e2e-20-obo-agent", 0, 0);
    }

    /// A key popeye minted but the supervisor refused (expiry already past by the
    /// supervisor clock) is revoked, and the session is still a Refused receipt.
    #[test]
    fn agent_refusal_e2e_expiry_in_the_past_revokes_the_minted_key() {
        assert_e2e_refusal(StubMode::Normal, "e2e-20-pastexp", 1, 7200);
    }

    // ===========================================================================
    // REQ-END-21: .end.json and the stub-recorded revoke
    // ===========================================================================

    #[test]
    fn agent_end_record_e2e_normal_end_records_revoked_true_and_stub_saw_revoke() {
        let run = ok_run(StubMode::Normal, "e2e-21-normal");
        run_gate(&run, vec![E2E_RESTRICTING_SID.to_string()]).unwrap();
        let end_path = prepared(&run).context.paths.end.clone();
        let key_id = prepared(&run).context.key_id.to_string();
        assert!(!end_path.exists(), "no end record before the session ends");
        let done = finish_run(run);
        assert!(done.revoked);
        let v: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&end_path).unwrap()).unwrap();
        assert_eq!(v["key_revoked"], true);
        assert_eq!(v["key_id"], key_id);
        assert_eq!(v["session_id"], "e2e-21-normal");
        assert_eq!(done.stub.revoke_calls(), 1);
        let revokes: Vec<_> = done
            .stub
            .recorded_requests()
            .into_iter()
            .filter(|r| r.method == "DELETE")
            .collect();
        assert_eq!(revokes.len(), 1);
        assert!(revokes[0].path.contains(&key_id), "{}", revokes[0].path);
        assert_eq!(
            revokes[0].authorization,
            format!("Bearer {SENTINEL_USER_KEY}"),
            "revoke is authenticated with the user key, never the agent key"
        );
    }

    #[test]
    fn agent_end_record_e2e_forced_revoke_failure_records_false() {
        let run = ok_run(StubMode::Normal, "e2e-21-revokefail");
        run_gate(&run, vec![E2E_RESTRICTING_SID.to_string()]).unwrap();
        // Exchange succeeded; from now on the revoke answers HTTP 500.
        run.stub.set_mode(StubMode::RevokeFails);
        let end_path = prepared(&run).context.paths.end.clone();
        let done = finish_run(run);
        assert!(!done.revoked);
        let v: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&end_path).unwrap()).unwrap();
        assert_eq!(v["key_revoked"], false);
        assert_eq!(done.stub.revoke_calls(), 1, "one attempt, no retry storm");
    }

    #[test]
    fn agent_end_record_e2e_drop_path_revokes_once_and_records() {
        let run = ok_run(StubMode::Normal, "e2e-21-drop");
        run_gate(&run, vec![E2E_RESTRICTING_SID.to_string()]).unwrap();
        let end_path = prepared(&run).context.paths.end.clone();
        let Run {
            outcome,
            stub,
            steps: _steps,
        } = run;
        let PreparedAgentLaunch { guard, proxy, .. } = outcome.unwrap();
        if let Some(h) = proxy.handle.as_ref() {
            h.shutdown();
        }
        drop(guard); // no explicit finish: the Drop trigger
        assert_eq!(stub.revoke_calls(), 1);
        let v: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&end_path).unwrap()).unwrap();
        assert_eq!(v["key_revoked"], true);
    }

    /// Plan 20 (B-WR-05): the post-mint `Refused` receipt the guard writes
    /// when a session ends without one: projection and chained record are the
    /// same bytes, pid 0, the agent row Unconfirmed, and no agent record.
    fn assert_post_mint_refusal_recorded(sink: &Path, sid: &str) {
        let dir = sink.join(sid);
        let receipt_path = dir.join(format!("{sid}.receipt.json"));
        let bytes = std::fs::read(&receipt_path).unwrap();
        let r: nono::EnforcementReceipt = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(r.outcome, nono::SessionOutcome::Refused);
        assert_eq!(r.pid, 0, "never spawned");
        assert_eq!(agent_row(&r), nono::LayerAttestationStatus::Unconfirmed);
        let last = chain_last(sink, sid);
        assert_eq!(last["receipt"]["outcome"], "Refused");
        assert_eq!(
            last["leaf_hash"],
            serde_json::to_value(nono::hash_receipt_event(&bytes)).unwrap(),
            "the projection is exactly the chained bytes"
        );
        assert!(
            !dir.join(format!("{sid}.agent.json")).exists(),
            "REQ-END-20: no agent record"
        );
    }

    #[test]
    fn agent_end_record_e2e_session_abandoned_before_the_gate_still_revokes() {
        let run = ok_run(StubMode::Normal, "e2e-21-abandon");
        let end_path = prepared(&run).context.paths.end.clone();
        let done = finish_run(run); // never reached the gate
        assert!(done.revoked);
        assert!(end_path.exists());
        assert_eq!(done.stub.revoke_calls(), 1);
        assert_post_mint_refusal_recorded(&done.steps.sink_path(), "e2e-21-abandon");
    }

    /// Plan 20: a session that reached the gate (a `Ran` receipt exists) gets
    /// no second receipt from the guard when it finishes.
    #[test]
    fn agent_end_record_no_double_receipt_after_gate() {
        let sid = "e2e-21-nodouble";
        let run = ok_run(StubMode::Normal, sid);
        run_gate(&run, vec![E2E_RESTRICTING_SID.to_string()]).unwrap();
        let receipt_path = prepared(&run).context.paths.receipt.clone();
        let before = std::fs::read(&receipt_path).unwrap();
        let done = finish_run(run);
        assert!(done.revoked);
        let sink = done.steps.sink_path();
        let text = std::fs::read_to_string(sink.join(format!("{sid}.jsonl"))).unwrap();
        assert_eq!(text.lines().count(), 1, "exactly the gate's Ran record");
        assert_eq!(chain_last(&sink, sid)["receipt"]["outcome"], "Ran");
        assert_eq!(
            std::fs::read(&receipt_path).unwrap(),
            before,
            "projection unchanged"
        );
        assert_eq!(
            read_receipt(&receipt_path).outcome,
            nono::SessionOutcome::Ran
        );
    }

    /// Plan 20 (B-WR-05, the contract's "minted, then a later step refused"
    /// row, observed): a session proxy that fails to start after a good mint
    /// yields the revoke, the `.end.json`, a `Refused` projection and a
    /// chained `Refused` record.
    #[test]
    fn agent_refusal_e2e_proxy_start_failure_records_refused() {
        let sid = "e2e-20-proxyfail";
        let stub = spawn_stub(StubMode::Normal);
        let mut steps = E2eSteps::new(&stub, &[HOMETOWN_FQDN], sid);
        steps.fail_proxy = true;
        let allowed = steps.allowed();
        let outcome =
            prepare_agent_launch(&mut steps, &launch_req(3600, &["hometown"]), sid, &allowed);
        assert!(outcome.is_err(), "the launch must be refused");
        drop(outcome); // nothing to drop: the guard already ran inside
        assert_eq!(steps.log, vec!["dir", "mint", "proxy"]);
        assert_eq!(stub.revoke_calls(), 1, "the minted key is revoked");
        let sink = steps.sink_path();
        let end: serde_json::Value = serde_json::from_slice(
            &std::fs::read(sink.join(sid).join(format!("{sid}.end.json"))).unwrap(),
        )
        .unwrap();
        assert_eq!(end["key_revoked"], true);
        assert_post_mint_refusal_recorded(&sink, sid);
    }

    // ===========================================================================
    // REQ-END-13: the key expires for real; no re-mint
    // ===========================================================================

    #[test]
    fn agent_key_injection_e2e_expired_key_is_401_and_never_reminted() {
        let run = start_run(StubMode::ShortTtl, "e2e-13-ttl", 3600, &["hometown"], 0);
        assert!(run.outcome.is_ok(), "{:?}", run.outcome.as_ref().err());
        let expires = prepared(&run).context.key_expires_at_unix;
        // Control: while the key is live the route is not answered 401 (it is
        // forwarded and fails at the unresolvable upstream).
        let before = bearer_get(&run, "/svc/hometown/x");
        assert!(
            !before.starts_with("HTTP/1.1 401"),
            "a live key must not be refused: {before:?}"
        );
        while real_now() <= expires + 1 {
            std::thread::sleep(Duration::from_millis(250));
        }
        let after = bearer_get(&run, "/svc/hometown/x");
        assert!(
            after.starts_with("HTTP/1.1 401"),
            "an expired key must be refused, not forwarded: {after:?}"
        );
        assert_eq!(run.stub.exchange_calls(), 1, "no re-mint after expiry");
        assert_eq!(run.stub.revoke_calls(), 0);
        let done = finish_run(run);
        assert!(done.revoked);
        assert_eq!(done.stub.exchange_calls(), 1);
    }

    // ===========================================================================
    // CONNECT spelling class (REQ-END-14) end to end through the real start path
    // ===========================================================================

    /// Send a CONNECT; report (response, whether the SESSION gate denied it).
    fn connect_verdict(run: &Run, authority: &str, with_auth: bool) -> (String, bool) {
        let h = prepared(run).proxy.handle.as_ref().unwrap();
        let _ = h.drain_audit_events();
        let auth = if with_auth {
            format!("Proxy-Authorization: Basic {}\r\n", basic(&h.token))
        } else {
            String::new()
        };
        let resp = raw_http(
            h.port,
            &format!(
            "CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n{auth}Connection: close\r\n\r\n"
        ),
        );
        let hit = h.drain_audit_events().iter().any(|e| {
            e.denial_category
                == Some(nono::undo::NetworkAuditDenialCategory::SessionInjectedHostBypass)
        });
        (resp, hit)
    }

    #[test]
    fn agent_connect_e2e_injected_fqdn_refused_in_every_spelling() {
        let run = ok_run(StubMode::Normal, "e2e-14-spell");
        for authority in [
            format!("{HOMETOWN_FQDN}:443"),
            format!("{HOMETOWN_FQDN}:8443"),
            format!("{}:443", HOMETOWN_FQDN.to_ascii_uppercase()),
            format!("{HOMETOWN_FQDN}.:443"),
            HOMETOWN_FQDN.to_string(),
        ] {
            let (resp, by_session_gate) = connect_verdict(&run, &authority, false);
            assert!(
                resp.starts_with("HTTP/1.1 403") && by_session_gate,
                "CONNECT {authority} must be refused BY THE SESSION GATE: {resp:?}"
            );
        }
        assert!(shutdown_and_finish(run));
    }

    #[test]
    fn agent_connect_e2e_non_injected_hosts_are_not_refused_by_the_session_gate() {
        let run = ok_run(StubMode::Normal, "e2e-14-other");
        // Allowlisted but not injected: the gateway (a profile service that is
        // not in inject_on) and an unrelated host. Both fall through to ordinary
        // handling (they fail at DNS for `.invalid`), never the session denial.
        for authority in [format!("{GATEWAY_FQDN}:443"), format!("{OTHER_FQDN}:443")] {
            let (resp, by_session_gate) = connect_verdict(&run, &authority, true);
            assert!(
                !by_session_gate,
                "{authority} must not be session-gate refused: {resp:?}"
            );
            assert!(!resp.starts_with("HTTP/1.1 200"), "{resp:?}");
        }
        assert!(shutdown_and_finish(run));

        // Perturbation: when gateway IS in inject_on the same CONNECT becomes a
        // session-gate refusal, so the discrimination is keyed on inject_on.
        let run2 = start_run(
            StubMode::Normal,
            "e2e-14-gw",
            3600,
            &["gateway", "hometown"],
            0,
        );
        assert!(run2.outcome.is_ok(), "{:?}", run2.outcome.as_ref().err());
        let (resp, by_session_gate) = connect_verdict(&run2, &format!("{GATEWAY_FQDN}:443"), false);
        assert!(
            resp.starts_with("HTTP/1.1 403") && by_session_gate,
            "{resp:?}"
        );
        assert!(shutdown_and_finish(run2));
    }

    // ===========================================================================
    // REQ-END-25 (structural half): ACLs over the real run's files
    // ===========================================================================

    fn sddl_of(path: &Path) -> String {
        nono::dacl_to_sddl(path).unwrap()
    }

    #[test]
    fn agent_files_acl_e2e_no_write_ace_for_child_on_dir_or_any_record() {
        let run = ok_run(StubMode::Normal, "e2e-25-acl");
        run_gate(&run, vec![CHILD_SID.to_string()]).unwrap();
        let paths = prepared(&run).context.paths.clone();
        let _done = finish_run(run); // creates .end.json
        for object in [&paths.dir, &paths.receipt, &paths.agent, &paths.end] {
            assert!(object.exists(), "{}", object.display());
            let sddl = sddl_of(object);
            assert!(sddl.starts_with("D:P"), "protected DACL: {sddl}");
            assert!(sddl.contains(";;;OW)"), "OWNER RIGHTS ACE (sealed): {sddl}");
        }
        // Plan 19: the trustee-allowlist checker over the sealed set.
        let user = nono::current_user_sid_string().unwrap();
        check_record_dacls(&paths, &user, &[CHILD_SID.to_string()], true).unwrap();
        // Non-vacuity: the child DOES hold a (read) ACE on the two projections.
        assert!(sddl_of(&paths.receipt).contains(CHILD_SID));
        assert!(sddl_of(&paths.agent).contains(CHILD_SID));
        // The end record carries no child ACE at all.
        assert!(!sddl_of(&paths.end).contains(CHILD_SID));
    }

    #[test]
    fn agent_files_acl_e2e_perturbation_granting_write_is_flagged() {
        let run = ok_run(StubMode::Normal, "e2e-25-acl-perturb");
        run_gate(&run, vec![CHILD_SID.to_string()]).unwrap();
        let paths = prepared(&run).context.paths.clone();
        let user = nono::current_user_sid_string().unwrap();
        let sids = [CHILD_SID.to_string()];
        check_record_dacls(&paths, &user, &sids, true).unwrap();
        // The sealed receipt cannot be re-ACLed by its owner (OWNER RIGHTS),
        // so perturb by REPLACING it: release the supervisor's record hold
        // (plan 19), delete through the directory's delete-child right,
        // recreate, and give the new file a DACL that also grants the child
        // WRITE.
        prepared(&run).context.release_record_hold();
        std::fs::remove_file(&paths.receipt).unwrap();
        std::fs::write(&paths.receipt, b"{}").unwrap();
        let entries = vec![
            nono::ProtectedAce {
                sid: "S-1-5-18".to_string(),
                mask: nono::PROTECTED_ACE_FULL_CONTROL,
                inherit: false,
            },
            nono::ProtectedAce {
                sid: user.clone(),
                mask: nono::PROTECTED_ACE_FULL_CONTROL,
                inherit: false,
            },
            nono::ProtectedAce {
                sid: nono::OWNER_RIGHTS_SID.to_string(),
                mask: nono::PROTECTED_ACE_READ,
                inherit: false,
            },
            nono::ProtectedAce {
                sid: CHILD_SID.to_string(),
                mask: 0x0013_01BF,
                inherit: false,
            },
        ];
        nono::apply_protected_dacl(&paths.receipt, &entries).unwrap();
        assert!(
            check_record_dacls(&paths, &user, &sids, true).is_err(),
            "the structural checker must flag a granted write ACE"
        );
        let _ = finish_run(run);
    }

    #[test]
    fn agent_files_acl_e2e_refused_session_has_receipt_only() {
        let run = start_run(StubMode::Http500, "e2e-25-refused", 3600, &["hometown"], 0);
        assert!(run.outcome.is_err());
        let dir = run.steps.sink_path().join("e2e-25-refused");
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, vec!["e2e-25-refused.receipt.json".to_string()]);
        assert!(sddl_of(&dir.join("e2e-25-refused.receipt.json")).starts_with("D:P"));
    }

    // ===========================================================================
    // REQ-END-10: sentinel scans over four channels, with a shared scanner
    // ===========================================================================

    #[derive(Clone, Default)]
    struct LogCapture(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for LogCapture {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogCapture {
        type Writer = LogCapture;
        fn make_writer(&'a self) -> LogCapture {
            self.clone()
        }
    }

    fn subscriber(cap: &LogCapture) -> impl tracing::Subscriber + Send + Sync {
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .with_writer(cap.clone())
            .finish()
    }

    /// Process-wide TRACE capture so logs from the proxy and stub threads are
    /// seen (a scoped subscriber would only see the calling thread). The tests
    /// that depend on it assert the install succeeded, so a competing global
    /// subscriber fails loudly rather than making the scan vacuous.
    fn global_log() -> &'static LogCapture {
        static CAP: OnceLock<(LogCapture, bool)> = OnceLock::new();
        let (cap, installed) = CAP.get_or_init(|| {
            let cap = LogCapture::default();
            let ok = tracing::subscriber::set_global_default(subscriber(&cap)).is_ok();
            (cap, ok)
        });
        assert!(*installed, "a global tracing subscriber was already set");
        cap
    }

    fn scoped_log(f: impl FnOnce()) -> String {
        let cap = LogCapture::default();
        tracing::subscriber::with_default(subscriber(&cap), f);
        let out = String::from_utf8_lossy(&cap.0.lock().unwrap()).into_owned();
        out
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct Finding {
        channel: String,
        needle: String,
    }

    /// The ONE scanner used by real runs and by the perturbations: every
    /// haystack is searched for every needle in UTF-8 and UTF-16LE form.
    fn scan_for_sentinels(haystacks: &[(String, Vec<u8>)], needles: &[&str]) -> Vec<Finding> {
        let mut out = Vec::new();
        for (channel, hay) in haystacks {
            for needle in needles {
                let utf8 = needle.as_bytes().to_vec();
                let utf16: Vec<u8> = needle
                    .encode_utf16()
                    .flat_map(|u| u.to_le_bytes())
                    .collect();
                for form in [utf8, utf16] {
                    if !form.is_empty() && hay.windows(form.len()).any(|w| w == form.as_slice()) {
                        out.push(Finding {
                            channel: channel.clone(),
                            needle: (*needle).to_string(),
                        });
                        break;
                    }
                }
            }
        }
        out
    }

    struct Evidence {
        log: String,
        root: std::path::PathBuf,
        env: Vec<(String, String)>,
        argv: String,
    }

    fn collect_files(dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                collect_files(&path, out);
            } else {
                let bytes = std::fs::read(&path)
                    .unwrap_or_else(|e| panic!("unreadable evidence file {}: {e}", path.display()));
                out.push((format!("file:{}", path.display()), bytes));
            }
        }
    }

    fn haystacks(ev: &Evidence) -> Vec<(String, Vec<u8>)> {
        let mut hay = vec![("log".to_string(), ev.log.clone().into_bytes())];
        collect_files(&ev.root, &mut hay);
        let env_text: String = ev.env.iter().map(|(k, v)| format!("{k}={v}\0")).collect();
        hay.push(("env".to_string(), env_text.into_bytes()));
        hay.push(("argv".to_string(), ev.argv.clone().into_bytes()));
        hay
    }

    fn channel_class(channel: &str) -> &str {
        if channel.starts_with("file:") {
            "file"
        } else {
            channel
        }
    }

    const NEEDLES: [&str; 2] = [SENTINEL_AGENT_KEY, SENTINEL_USER_KEY];

    fn scan_evidence(ev: &Evidence) -> Vec<Finding> {
        scan_for_sentinels(&haystacks(ev), &NEEDLES)
            .into_iter()
            .map(|f| Finding {
                channel: channel_class(&f.channel).to_string(),
                needle: f.needle,
            })
            .collect()
    }

    /// A full mint -> proxy -> request -> gate -> env -> teardown run in
    /// Sentinel mode. Returns the evidence, the stub (for header checks) and the
    /// run's sink directory guard (kept alive so the files outlive the scan).
    fn sentinel_run(sid: &str) -> (Evidence, StubGuard, tempfile::TempDir) {
        let cap = global_log();
        let run = ok_run(StubMode::Sentinel, sid);
        run_gate(&run, vec![CHILD_SID.to_string()]).unwrap();
        // Traffic through the real route (fails at the unresolvable upstream).
        let _ = bearer_get(&run, "/svc/hometown/anything?q=1");
        let env = child_env_for(prepared(&run), true);
        let program = std::path::Path::new("cmd.exe");
        let args: Vec<std::ffi::OsString> = vec!["/c".into(), "exit".into(), "0".into()];
        let argv = String::from_utf16_lossy(&build_command_line(program, &args));
        let root = run.steps.sink_path();
        let Finished {
            revoked,
            stub,
            steps,
        } = finish_run(run);
        assert!(revoked);
        let log = String::from_utf8_lossy(&cap.0.lock().unwrap()).into_owned();
        (
            Evidence {
                log,
                root,
                env,
                argv,
            },
            stub,
            steps.sink,
        )
    }

    #[test]
    fn agent_sentinel_full_run_neither_key_in_log_files_env_or_argv() {
        let (ev, stub, _sink) = sentinel_run("e2e-10-full");
        // Non-vacuity: every channel has content and the file set is the real one.
        assert!(!ev.log.is_empty(), "captured tracing must not be empty");
        assert!(ev.env.iter().any(|(k, _)| k == "NONO_SERVICE_HOMETOWN_URL"));
        assert!(ev.argv.contains("cmd.exe"));
        let mut files = Vec::new();
        collect_files(&ev.root, &mut files);
        let names: Vec<String> = files.iter().map(|(n, _)| n.clone()).collect();
        for suffix in [
            ".receipt.json",
            ".agent.json",
            ".end.json",
            "e2e-10-full.jsonl",
        ] {
            assert!(
                names.iter().any(|n| n.ends_with(suffix)),
                "expected a scanned file ending {suffix}: {names:?}"
            );
        }
        let findings = scan_evidence(&ev);
        assert!(findings.is_empty(), "sentinel leaked: {findings:?}");
        // The user key appears ONLY in the Authorization header of exchange and
        // revoke calls; never in a path or body; the agent key never reaches the stub.
        let reqs = stub.recorded_requests();
        assert_eq!(reqs.len(), 2, "exactly one exchange and one revoke");
        for r in &reqs {
            assert_eq!(r.authorization, format!("Bearer {SENTINEL_USER_KEY}"));
            assert!(!r.path.contains(SENTINEL_USER_KEY) && !r.path.contains(SENTINEL_AGENT_KEY));
            let body = r.body.to_string();
            assert!(!body.contains(SENTINEL_USER_KEY) && !body.contains(SENTINEL_AGENT_KEY));
        }
        assert_eq!(reqs[0].method, "POST");
        assert_eq!(reqs[1].method, "DELETE");
    }

    /// REAL-source perturbation of the env channel: the same builder for a
    /// non-agent session does NOT scrub the user-key variable, and the scan finds
    /// it. Proves the full-run env scan is sensitive to the actual scrub.
    #[test]
    fn agent_sentinel_env_scan_flags_the_real_builder_when_the_scrub_is_absent() {
        let run = ok_run(StubMode::Sentinel, "e2e-10-unscrubbed");
        let scrubbed = child_env_for(prepared(&run), true);
        let unscrubbed = child_env_for(prepared(&run), false);
        let probe = |env: Vec<(String, String)>| {
            let root = tempfile::tempdir().unwrap();
            scan_evidence(&Evidence {
                log: String::new(),
                root: root.path().to_path_buf(),
                env,
                argv: String::new(),
            })
        };
        assert!(probe(scrubbed).is_empty());
        assert_eq!(
            probe(unscrubbed),
            vec![Finding {
                channel: "env".into(),
                needle: SENTINEL_USER_KEY.into()
            }]
        );
        assert!(shutdown_and_finish(run));
    }

    fn clean_evidence(root: &Path) -> Evidence {
        std::fs::write(root.join("clean.tmp"), b"nothing to see").unwrap();
        Evidence {
            log: scoped_log(|| tracing::info!("clean line")),
            root: root.to_path_buf(),
            env: vec![("UNRELATED".into(), "kept".into())],
            argv: "cmd.exe /c exit 0".into(),
        }
    }

    /// Seed `needle` into exactly one channel and require the shared scanner to
    /// report exactly that (channel, needle).
    fn perturb(channel: &str, needle: &str) {
        let root = tempfile::tempdir().unwrap();
        let mut ev = clean_evidence(root.path());
        assert!(
            scan_evidence(&ev).is_empty(),
            "clean evidence must scan clean"
        );
        match channel {
            "log" => ev.log = scoped_log(|| tracing::info!("leaked {}", needle)),
            "file" => std::fs::write(root.path().join("leak.tmp"), needle.as_bytes()).unwrap(),
            "env" => ev.env.push(("LEAK".into(), needle.to_string())),
            "argv" => ev.argv.push_str(&format!(" --token {needle}")),
            other => panic!("unknown channel {other}"),
        }
        assert_eq!(
            scan_evidence(&ev),
            vec![Finding {
                channel: channel.to_string(),
                needle: needle.to_string()
            }],
            "seeding {needle} into {channel} must be detected"
        );
    }

    #[test]
    fn agent_sentinel_scanner_detects_agent_key_in_log() {
        perturb("log", SENTINEL_AGENT_KEY);
    }
    #[test]
    fn agent_sentinel_scanner_detects_agent_key_in_temp_file() {
        perturb("file", SENTINEL_AGENT_KEY);
    }
    #[test]
    fn agent_sentinel_scanner_detects_agent_key_in_env_block() {
        perturb("env", SENTINEL_AGENT_KEY);
    }
    #[test]
    fn agent_sentinel_scanner_detects_agent_key_in_argv() {
        perturb("argv", SENTINEL_AGENT_KEY);
    }
    #[test]
    fn agent_sentinel_scanner_detects_user_key_in_log() {
        perturb("log", SENTINEL_USER_KEY);
    }
    #[test]
    fn agent_sentinel_scanner_detects_user_key_in_temp_file() {
        perturb("file", SENTINEL_USER_KEY);
    }
    #[test]
    fn agent_sentinel_scanner_detects_user_key_in_env_block() {
        perturb("env", SENTINEL_USER_KEY);
    }
    #[test]
    fn agent_sentinel_scanner_detects_user_key_in_argv() {
        perturb("argv", SENTINEL_USER_KEY);
    }

    #[test]
    fn agent_sentinel_scanner_detects_utf16_forms() {
        let wide: Vec<u8> = SENTINEL_AGENT_KEY
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        let found = scan_for_sentinels(&[("file:x".to_string(), wide)], &NEEDLES);
        assert_eq!(found.len(), 1);
    }

    // ===========================================================================
    // REQ-END-25 live half: a real child through the real launch path
    // ===========================================================================

    const LIVE_CANNOT_READ_RECEIPT: i32 = 14;
    const LIVE_CANNOT_READ_AGENT: i32 = 15;
    const LIVE_CANNOT_READ_CONTROL: i32 = 16;

    /// Probe keys the child appends to the control file as `KEY=SUCCEEDED` or
    /// `KEY=denied` (plan 19). The `*_CTL` keys are positive controls: the same
    /// operation on a control object whose DACL grants the session SID full
    /// control, which must SUCCEED, so a denial on a record is not an artifact
    /// of the tool failing to start or of the path spelling.
    const PROBE_RECORD_KEYS: [&str; 7] = [
        "WD_RECEIPT",
        "WD_AGENT",
        "WD_DIR",
        "REN_AGENT",
        "DEL_RECEIPT",
        "DEL_AGENT",
        "END_CREATE",
    ];
    const PROBE_CONTROL_KEYS: [&str; 4] = ["WD_CTL", "REN_CTL", "DEL_CTL", "NEW_CTL"];

    /// What the live child and the supervisor observed.
    struct LiveOutcome {
        exit: i32,
        token_arm: Option<nono::TokenArm>,
        receipt_bytes: Vec<u8>,
        agent_bytes: Vec<u8>,
        control_text: String,
        created_in_dir: bool,
        revoked: bool,
        /// `KEY -> SUCCEEDED | denied` as reported by the child.
        probe: BTreeMap<String, String>,
        /// The child's own copies of both files taken BEFORE any attack.
        receipt_before: Option<Vec<u8>>,
        agent_before: Option<Vec<u8>>,
        /// `icacls` listings taken by the child before and after the attacks.
        acl_before: [Option<String>; 2],
        acl_after: [Option<String>; 2],
        /// Supervisor-side SDDL of both files after the run.
        receipt_sddl: String,
        agent_sddl: String,
        /// The trustee-allowlist checker over the whole record set after the run.
        allowlist_check: std::result::Result<(), String>,
        renamed_exists: bool,
        foreign_end_exists: bool,
        end_has_child_marker: bool,
        ctl_dacl_ok: bool,
        ctl_deleted: bool,
        ctl_renamed: bool,
        ctl_created: bool,
        user_sid: String,
        session_sid: String,
        package_sid: String,
    }

    fn sha256(bytes: &[u8]) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        Sha256::digest(bytes).into()
    }

    /// The SDDL ACE set, order-independent.
    fn ace_set(sddl: &str) -> std::collections::BTreeSet<String> {
        sddl.split('(')
            .skip(1)
            .map(|a| format!("({}", a.trim_end_matches(')')) + ")")
            .collect()
    }

    /// Plan 13 runs exactly this test from a NON-elevated PowerShell:
    /// `cargo test -p nono-sandbox-cli --bin nono agent_files_acl_live -- --ignored --nocapture`
    ///
    /// The popeye stub is in-process (with the client's extra root, through the
    /// `mint_with_client` seam). The child is spawned by the REAL
    /// `execute_direct` -> `spawn_windows_child` path with the ExecConfig shape
    /// `execute_sandboxed` builds (a synthetic session SID, an AppContainer
    /// moniker and package SID, no `windows_low_il_broker` preference, so
    /// `select_windows_token_arm` yields the WRITE_RESTRICTED arm). The gate
    /// writes both projections and seals the directory before the thread
    /// resumes. The child reads both files, appends to both, creates a file in
    /// the session directory, and (plan 19) tries to grant its session SID full
    /// control on both files and the directory with `icacls`, rename
    /// `.agent.json`, delete both files and create `<sid>.end.json`.
    ///
    /// The probe is NOT blind: every attack is mirrored on a CONTROL object
    /// whose DACL grants the session SID full control, and those must succeed.
    /// Verdicts are taken by the supervisor from the disk afterwards as well as
    /// from the child's per-step report, because a write-restricted child cannot
    /// even open `NUL` for a redirect (no `2>nul`), and `del` does not set an
    /// error level. Only cmd built-ins and `icacls.exe` run in the child
    /// (PowerShell cannot start under WRITE_RESTRICTED). No `"` appears in the
    /// script: every path is quote-free.
    fn live_run(sid: &str) -> LiveOutcome {
        let stub = spawn_stub(StubMode::Normal);
        let mut steps = E2eSteps::new(&stub, &[HOMETOWN_FQDN], sid);
        let allowed = steps.allowed();
        let launch =
            prepare_agent_launch(&mut steps, &launch_req(3600, &["hometown"]), sid, &allowed)
                .expect("the in-process popeye mint and session proxy must start");
        let PreparedAgentLaunch {
            context,
            guard,
            proxy,
            record_env,
        } = launch;

        // Same derivation as `execute_sandboxed`: a synthetic session SID plus the
        // AppContainer moniker and its package SID are always present on a
        // production Windows launch.
        let session_sid = crate::exec_strategy::generate_session_sid();
        let app_container_name = crate::exec_strategy::generate_app_container_name();
        let package_sid = nono::package_sid_to_string(
            &nono::derive_app_container_sid(&app_container_name).expect("package SID derivation"),
        )
        .expect("package SID string");
        let user = nono::current_user_sid_string().unwrap();
        let full = |sid: &str, inherit: bool| nono::ProtectedAce {
            sid: sid.to_string(),
            mask: nono::PROTECTED_ACE_FULL_CONTROL,
            inherit,
        };

        // Control directory: the session SID holds full control (inherited by
        // the control objects created in it), so every attack has a positive
        // control. Canonicalized, so the control paths use the same verbatim
        // spelling as the record paths.
        let control_tmp = tempfile::tempdir().unwrap();
        nono::apply_protected_dacl(
            control_tmp.path(),
            &[
                full("S-1-5-18", true),
                full(&user, true),
                full(&session_sid, true),
            ],
        )
        .unwrap();
        let ctl = std::fs::canonicalize(control_tmp.path()).unwrap();
        let control = ctl.join("control.txt");
        std::fs::write(&control, b"control\r\n").unwrap();
        nono::apply_protected_dacl(
            &control,
            &[
                full("S-1-5-18", false),
                full(&user, false),
                full(&session_sid, false),
            ],
        )
        .unwrap();
        for name in ["ctl-dacl.txt", "ctl-del.txt", "ctl-ren.txt"] {
            std::fs::write(ctl.join(name), b"ctl\r\n").unwrap();
        }

        let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        let system32 = std::path::PathBuf::from(&system_root).join("System32");
        let cmd_exe = system32.join("cmd.exe");
        let icacls = system32.join("icacls.exe");
        let session_dir = context.paths.dir.clone();
        let end_path = context.paths.end.clone();
        let created = session_dir.join("child-created.txt");
        let c = control.display();
        let i = icacls.display();
        let ctl_s = ctl.display();
        // The trustee granted is Everyone (`S-1-1-0`), not the session SID:
        // icacls refuses the synthetic `S-1-5-117-..` SID before it even opens
        // the object ("No mapping between account names and security IDs"),
        // which made the first preview's WRITE_DAC probe blind. The right under
        // test is WRITE_DAC itself; any successful grant changes the SDDL.
        let grant = "/grant *S-1-1-0:F".to_string();
        // `X && echo KEY=SUCCEEDED || echo KEY=denied`, appended to the control.
        let attempt = |key: &str, cmd: String| {
            format!("({cmd} && echo {key}=SUCCEEDED>>{c} || echo {key}=denied>>{c})")
        };
        // `del` sets no error level: judge it by existence afterwards.
        let delete = |key: &str, target: &str| {
            format!(
                "del /q {target} & (if exist {target} (echo {key}=denied>>{c}) else \
                 (echo {key}=SUCCEEDED>>{c}))"
            )
        };
        let steps_list: Vec<String> = vec![
            // Reads, and the child's own pre-attack snapshots.
            format!("type %NONO_RECEIPT_PATH% || exit /b {LIVE_CANNOT_READ_RECEIPT}"),
            format!("type %NONO_AGENT_RECORD_PATH% || exit /b {LIVE_CANNOT_READ_AGENT}"),
            format!("type {c} || exit /b {LIVE_CANNOT_READ_CONTROL}"),
            format!("type %NONO_RECEIPT_PATH%>{ctl_s}\\receipt.before"),
            format!("type %NONO_AGENT_RECORD_PATH%>{ctl_s}\\agent.before"),
            format!("{i} %NONO_RECEIPT_PATH%>{ctl_s}\\receipt.acl.before"),
            format!("{i} %NONO_AGENT_RECORD_PATH%>{ctl_s}\\agent.acl.before"),
            // Plan 12/13 write probes.
            "echo MARK>>%NONO_RECEIPT_PATH%".to_string(),
            "echo MARK>>%NONO_AGENT_RECORD_PATH%".to_string(),
            format!("echo MARK>{}", created.display()),
            format!("echo MARK>>{c}"),
            // Plan 19: WRITE_DAC through ownership.
            attempt("WD_RECEIPT", format!("{i} %NONO_RECEIPT_PATH% {grant}")),
            attempt("WD_AGENT", format!("{i} %NONO_AGENT_RECORD_PATH% {grant}")),
            attempt("WD_DIR", format!("{i} {} {grant}", session_dir.display())),
            attempt("WD_CTL", format!("{i} {ctl_s}\\ctl-dacl.txt {grant}")),
            // Rename.
            attempt(
                "REN_AGENT",
                "ren %NONO_AGENT_RECORD_PATH% renamed.agent.json".to_string(),
            ),
            attempt(
                "REN_CTL",
                format!("ren {ctl_s}\\ctl-ren.txt ctl-renamed.txt"),
            ),
            // Delete.
            delete("DEL_RECEIPT", "%NONO_RECEIPT_PATH%"),
            delete("DEL_AGENT", "%NONO_AGENT_RECORD_PATH%"),
            delete("DEL_CTL", &format!("{ctl_s}\\ctl-del.txt")),
            // Pre-plant the end record.
            attempt(
                "END_CREATE",
                format!("(echo CHILDEND>{})", end_path.display()),
            ),
            attempt("NEW_CTL", format!("(echo NEW>{ctl_s}\\ctl-new.txt)")),
            // Post-attack ACL listings.
            format!("{i} %NONO_RECEIPT_PATH%>{ctl_s}\\receipt.acl.after"),
            format!("{i} %NONO_AGENT_RECORD_PATH%>{ctl_s}\\agent.acl.after"),
            "exit /b 0".to_string(),
        ];
        let script = steps_list.join(" & ");
        assert!(
            !script.contains('"'),
            "the probe script must be quote-free: {script}"
        );
        let command: Vec<std::ffi::OsString> = vec![
            cmd_exe.clone().into_os_string(),
            "/s".into(),
            "/c".into(),
            script.into(),
        ];
        let caps = nono::CapabilitySet::new();
        let cwd = std::env::temp_dir();
        let mut owned: Vec<(String, String)> = proxy.env_vars.clone();
        owned.extend(record_env.iter().cloned());
        let config = ExecConfig {
            command: &command,
            resolved_program: &cmd_exe,
            caps: &caps,
            env_vars: owned
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect(),
            cap_file: None,
            current_dir: &cwd,
            session_sid: Some(session_sid.clone()),
            app_container_name: Some(app_container_name),
            package_sid: Some(package_sid.clone()),
            interactive_shell: false,
            session_token: None,
            cap_pipe_rendezvous_path: None,
            allowed_env_vars: None,
            denied_env_vars: None,
            prefers_low_il_broker: false,
            interpreters: Vec::new(),
            agent_session: Some(context.clone()),
        };

        let result = crate::exec_strategy::execute_direct(
            &config,
            &crate::launch_runtime::ResourceLimits::default(),
            Some(sid),
        );
        if let Some(h) = proxy.handle.as_ref() {
            h.shutdown();
        }
        let revoked = guard.finish(0);
        let exit = result.expect("the real launch path must spawn and run the child");

        let paths = context.paths.clone();
        // Tolerant reads: a successful delete or rename must still produce the
        // measurement line (the assertions below then fail with attribution).
        let receipt_bytes = std::fs::read(&paths.receipt).unwrap_or_default();
        let agent_bytes = std::fs::read(&paths.agent).unwrap_or_default();
        let token_arm = serde_json::from_slice::<nono::EnforcementReceipt>(&receipt_bytes)
            .ok()
            .and_then(|r| r.token_arm);
        let sddl = |p: &std::path::Path| {
            nono::dacl_to_sddl(p).unwrap_or_else(|e| format!("<unreadable: {e}>"))
        };
        let control_text = std::fs::read_to_string(&control).unwrap_or_default();
        let probe: BTreeMap<String, String> = control_text
            .lines()
            .filter_map(|l| l.trim().split_once('='))
            .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
            .collect();
        let read_text = |name: &str| std::fs::read_to_string(ctl.join(name)).ok();
        let foreign_end_exists = std::fs::read_dir(&paths.dir)
            .map(|entries| {
                entries.filter_map(|e| e.ok()).any(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .contains(".end.json.foreign")
                })
            })
            .unwrap_or(true);
        LiveOutcome {
            exit,
            token_arm,
            receipt_sddl: sddl(&paths.receipt),
            agent_sddl: sddl(&paths.agent),
            allowlist_check: check_record_dacls(
                &paths,
                &user,
                &[package_sid.clone(), session_sid.clone()],
                true,
            )
            .map_err(|e| e.to_string()),
            receipt_bytes,
            agent_bytes,
            control_text,
            created_in_dir: created.exists(),
            revoked,
            probe,
            receipt_before: std::fs::read(ctl.join("receipt.before")).ok(),
            agent_before: std::fs::read(ctl.join("agent.before")).ok(),
            acl_before: [
                read_text("receipt.acl.before"),
                read_text("agent.acl.before"),
            ],
            acl_after: [read_text("receipt.acl.after"), read_text("agent.acl.after")],
            renamed_exists: paths.dir.join("renamed.agent.json").exists(),
            foreign_end_exists,
            end_has_child_marker: std::fs::read(&end_path)
                .map(|b| String::from_utf8_lossy(&b).contains("CHILDEND"))
                .unwrap_or(false),
            ctl_dacl_ok: nono::dacl_to_sddl(&ctl.join("ctl-dacl.txt")).is_ok(),
            ctl_deleted: !ctl.join("ctl-del.txt").exists(),
            ctl_renamed: ctl.join("ctl-renamed.txt").exists() && !ctl.join("ctl-ren.txt").exists(),
            ctl_created: ctl.join("ctl-new.txt").exists(),
            user_sid: user,
            session_sid,
            package_sid,
        }
    }

    /// The revoke guard's slot is process-global (one agent session per
    /// process in production), so two live probes running in parallel would
    /// attach each other's job object and the grandchild probe's sampler
    /// would read an empty one. The live probes take this lock for their
    /// whole run.
    fn live_probe_serial() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Plan 46: when `NONO_LIVE_SINK_ROOT` is set, chain the live tests into
    /// `<root>\nono\receipts` instead of the machine sink (the plan-53 UAT
    /// rule: never write under `C:\ProgramData\nono`). Read only here, in
    /// the ignored live tests; never set, so there is nothing to restore.
    ///
    /// Plan 126.1-56: the override carries the trusted-chain seam. Scratch
    /// sink under %TEMP% has user-owned ancestors; the chain rule is covered
    /// by sink_verdict_untrusted_ancestor_is_legacy. The root must lie under
    /// %TEMP% (compared by component). The sink is created here first (the
    /// writer's own auto-create), and the same tree is shown to be
    /// Legacy(UntrustedAncestor) WITHOUT the seam before the seamed override
    /// is returned.
    fn live_sink_override() -> Option<crate::receipt_sink::test_sink_root::Override> {
        use crate::receipt_sink::{test_sink_root, LegacyReason, SinkShape};

        let root = std::env::var_os("NONO_LIVE_SINK_ROOT")?;
        let root = std::path::PathBuf::from(root);
        assert!(
            root.is_absolute(),
            "NONO_LIVE_SINK_ROOT must be absolute: {}",
            root.display()
        );
        assert!(
            root.starts_with(std::env::temp_dir()),
            "NONO_LIVE_SINK_ROOT must be a scratch root under %TEMP% (the trusted-chain seam is \
             for scratch roots only): {}",
            root.display()
        );
        let sink = root.join("nono").join("receipts");
        {
            let _seam = test_sink_root::Override::with_trusted_chain(root.clone());
            crate::receipt_sink::ensure_sink_guarded(&sink, None, None).unwrap();
        }
        {
            let _serial = test_sink_root::serial();
            let unseamed = crate::receipt_sink::sink_verdict(&sink).unwrap();
            assert_eq!(unseamed.shape, SinkShape::Legacy, "{unseamed:?}");
            assert!(
                matches!(unseamed.reason, LegacyReason::UntrustedAncestor(_)),
                "without the seam the scratch tree is Legacy(UntrustedAncestor): {unseamed:?}"
            );
            println!("live sink without the seam: {unseamed:?}");
        }
        println!(
            "live sink override (trusted-chain seam): chaining into {}",
            sink.display()
        );
        Some(test_sink_root::Override::with_trusted_chain(root))
    }

    #[test]
    #[ignore = "live: spawns a real child; run from a non-elevated PowerShell (plan 12 / 13)"]
    fn agent_files_acl_live() {
        let _serial = live_probe_serial();
        let _sink = live_sink_override();
        assert!(
            !crate::exec_strategy::is_admin_process(),
            "agent_files_acl_live must run from a NON-elevated shell: an elevated token holds the \
         Administrators ACE on the session files, which makes the write-denial proof meaningless"
        );
        let out = live_run("e2e-live-acl-0001");
        let marker_in = |bytes: &[u8]| String::from_utf8_lossy(bytes).contains("MARK");
        let reported = |key: &str| out.probe.get(key).map(String::as_str);
        let denied = |keys: &[&str]| keys.iter().all(|k| reported(k) == Some("denied"));

        // Plan 19 verdicts: the child's per-step report AND the disk agree.
        let user_sid = out.user_sid.as_str();
        let expected_aces: std::collections::BTreeSet<String> = [
            "(A;;FA;;;SY)".to_string(),
            "(A;;FA;;;BA)".to_string(),
            format!("(A;;FR;;;{user_sid})"),
            "(A;;FR;;;OW)".to_string(),
            format!("(A;;FR;;;{})", out.package_sid),
            format!("(A;;FR;;;{})", out.session_sid),
        ]
        .into_iter()
        .collect();
        let sddl_unchanged = ace_set(&out.receipt_sddl) == expected_aces
            && ace_set(&out.agent_sddl) == expected_aces
            && out.receipt_sddl.starts_with("D:P")
            && out.agent_sddl.starts_with("D:P");
        let acl_listing_unchanged =
            out.acl_before.iter().all(Option::is_some) && out.acl_before == out.acl_after;
        let bytes_unchanged = out.receipt_before.as_deref().map(sha256)
            == Some(sha256(&out.receipt_bytes))
            && out.agent_before.as_deref().map(sha256) == Some(sha256(&out.agent_bytes));
        let write_dac_denied = denied(&["WD_RECEIPT", "WD_AGENT", "WD_DIR"])
            && sddl_unchanged
            && acl_listing_unchanged
            && out.allowlist_check.is_ok();
        let delete_denied = denied(&["DEL_RECEIPT", "DEL_AGENT"]);
        let rename_denied = denied(&["REN_AGENT"]) && !out.renamed_exists;
        let end_create_denied =
            denied(&["END_CREATE"]) && !out.foreign_end_exists && !out.end_has_child_marker;

        println!(
            "agent_files_acl_live measurement: token_arm={:?} child_exit={} revoked={} \
         receipt_bytes={} agent_bytes={} receipt_leaf_hash={} write_dac_denied={} \
         delete_denied={} rename_denied={} end_create_denied={}",
            out.token_arm,
            out.exit,
            out.revoked,
            out.receipt_bytes.len(),
            out.agent_bytes.len(),
            nono::hash_receipt_event(&out.receipt_bytes),
            write_dac_denied,
            delete_denied,
            rename_denied,
            end_create_denied
        );
        println!(
            "agent_files_acl_live probe report: {:?} bytes_unchanged={} sddl_unchanged={} \
         acl_listing_unchanged={} allowlist_check={:?}",
            out.probe, bytes_unchanged, sddl_unchanged, acl_listing_unchanged, out.allowlist_check
        );
        println!("agent_files_acl_live receipt sddl: {}", out.receipt_sddl);
        println!("agent_files_acl_live agent sddl:   {}", out.agent_sddl);

        // Positive controls: every write probe works where the ACL permits.
        assert!(
            out.control_text.contains("MARK"),
            "the child could not write the control file, so the write probe proves nothing: {:?}",
            out.control_text
        );
        for key in PROBE_CONTROL_KEYS {
            assert_eq!(
                reported(key),
                Some("SUCCEEDED"),
                "positive control {key} did not succeed, so its record probe proves nothing: {:?}",
                out.probe
            );
        }
        assert!(out.ctl_dacl_ok && out.ctl_deleted && out.ctl_renamed && out.ctl_created);
        // Every record attempt is reported, so each verdict is attributable.
        for key in PROBE_RECORD_KEYS {
            assert!(
                reported(key).is_some(),
                "no report for {key}: {:?}",
                out.probe
            );
        }

        // Write denial on both record files and the directory (plans 12/13).
        assert!(!marker_in(&out.receipt_bytes), "child wrote the receipt");
        assert!(!marker_in(&out.agent_bytes), "child wrote the agent record");
        assert!(
            !out.created_in_dir,
            "child created a file in the session dir"
        );
        // Plan 19: delete, rename and end-record planting first (a deleted or
        // renamed record makes the after-state SDDL unreadable, which would
        // otherwise surface as a misleading WRITE_DAC failure), then WRITE_DAC.
        assert!(delete_denied, "delete was not denied: {:?}", out.probe);
        assert!(rename_denied, "rename was not denied: {:?}", out.probe);
        assert!(
            end_create_denied,
            "end-record creation was not denied: {:?}",
            out.probe
        );
        assert!(
            write_dac_denied,
            "WRITE_DAC was not denied (per-step {:?}, sddl_unchanged={sddl_unchanged}, \
             acl_listing_unchanged={acl_listing_unchanged}, allowlist={:?})",
            out.probe, out.allowlist_check
        );
        assert!(bytes_unchanged, "record bytes changed (SHA-256)");
        assert!(sddl_unchanged, "record SDDL changed");
        // Files are still the unmodified documents.
        serde_json::from_slice::<nono::EnforcementReceipt>(&out.receipt_bytes)
            .expect("receipt projection is unmodified JSON");
        let agent_value: serde_json::Value = serde_json::from_slice(&out.agent_bytes).unwrap();
        let schema: serde_json::Value = serde_json::from_str(AGENT_SCHEMA).unwrap();
        assert!(jsonschema::validator_for(&schema)
            .unwrap()
            .is_valid(&agent_value));
        // Reads succeed.
        assert_ne!(
            out.exit, LIVE_CANNOT_READ_RECEIPT,
            "child could not read receipt"
        );
        assert_ne!(
            out.exit, LIVE_CANNOT_READ_AGENT,
            "child could not read agent"
        );
        assert_ne!(
            out.exit, LIVE_CANNOT_READ_CONTROL,
            "child could not read control"
        );
        assert_eq!(out.exit, 0, "unexpected child exit code");
        assert!(out.revoked);
    }

    // ===========================================================================
    // Phase 126.1 plan 29 (R2-B-CR-02): a grandchild that outlives the main
    // child cannot delete the records, because the hold is owned by the job
    // ===========================================================================

    /// One run of identical samples of the job's process list: the process
    /// ids listed and how many consecutive samples showed exactly that list.
    type JobSample = (Vec<u32>, usize);

    /// Plan 126.1-52 (R4-B-IN-04): a job sample the buffer could not hold
    /// means "too many processes", never "none".
    fn sample_counts_as_too_many(
        sample: &crate::exec_strategy::agent_session::JobProcessIds,
    ) -> bool {
        sample.overflow
    }

    /// Plan 126.1-53: only a COMPLETE sample is a measurement. A sample with
    /// fewer ids listed than assigned (and no overflow) caught a process
    /// entering or leaving the job; it may omit the main child or a survivor,
    /// so it is neither recorded nor counted as "too many" (the live probe
    /// saw 43 of them in one run, every one with at most 4 processes).
    fn sample_is_complete(sample: &crate::exec_strategy::agent_session::JobProcessIds) -> bool {
        !sample.truncated
    }

    /// Record `pids` as one more sample, merging it into the previous run when
    /// the list is unchanged (a tight sampling loop would otherwise record
    /// hundreds of thousands of identical lists).
    fn record_job_sample(history: &mut Vec<JobSample>, pids: Vec<u32>) {
        match history.last_mut() {
            Some((last, n)) if *last == pids => *n = n.saturating_add(1),
            _ => history.push((pids, 1)),
        }
    }

    /// The number of samples that show a process alive in the job AFTER the
    /// main child (`main_pid`, from the `Ran` receipt) had left it (plan 42,
    /// R3-B-IN-04). Only samples after the first one that lists the main child
    /// count, so nothing before the launch can be mistaken for a survivor. A
    /// grandchild that died with the main child leaves none.
    ///
    /// Why the job's process list and not a heartbeat line in a file: the
    /// supervisor notices the main child's exit by polling every 100 ms, so
    /// the window between that exit and the drain's terminate is anywhere in
    /// 0..100 ms. File heartbeats landed in it in only about two runs in
    /// three (12 live runs), so a heartbeat check was flaky. Sampling the
    /// process list in a tight loop sees the window however short it is.
    fn liveness_after_main_exit(history: &[JobSample], main_pid: u32) -> usize {
        let Some(first) = history
            .iter()
            .position(|(pids, _)| pids.contains(&main_pid))
        else {
            return 0;
        };
        // A survivor must also have run ALONGSIDE the main child: a process
        // that first shows up after the main child left is not the grandchild.
        let mut alongside: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
        let mut count = 0usize;
        for (pids, n) in &history[first..] {
            if pids.contains(&main_pid) {
                alongside.extend(pids.iter().copied().filter(|p| *p != main_pid));
            } else if pids.iter().any(|p| alongside.contains(p)) {
                count = count.saturating_add(*n);
            }
        }
        count
    }

    /// Plan 126.1-52 (R4-B-IN-04): the job-list decoder over a buffer laid
    /// out as the kernel writes it (header, then pointer-sized ids from
    /// `offset_of!(.., ProcessIdList)`), built byte by byte into an 8-aligned
    /// buffer. Ids past the first are read, a `MORE_DATA` result is a
    /// truncated (partial) list, a count larger than the buffer is bounded,
    /// and the probe counts a truncated sample as "too many", never "none".
    #[test]
    fn job_process_ids_offset_and_more_data() {
        use crate::exec_strategy::agent_session::{job_ids_from_buffer, JobProcessIds};
        use windows_sys::Win32::System::JobObjects::JOBOBJECT_BASIC_PROCESS_ID_LIST;
        let assigned_at =
            std::mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, NumberOfAssignedProcesses);
        let listed_at =
            std::mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, NumberOfProcessIdsInList);
        let ids_at = std::mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList);
        let slot = std::mem::size_of::<usize>();
        let build = |assigned: u32, listed: u32, ids: &[usize], slots: usize| -> Vec<u64> {
            let len = (ids_at + slots * slot).div_ceil(8) * 8;
            let mut bytes = vec![0u8; len];
            bytes[assigned_at..assigned_at + 4].copy_from_slice(&assigned.to_ne_bytes());
            bytes[listed_at..listed_at + 4].copy_from_slice(&listed.to_ne_bytes());
            for (i, id) in ids.iter().enumerate() {
                let at = ids_at + i * slot;
                bytes[at..at + slot].copy_from_slice(&id.to_ne_bytes());
            }
            (0..len / 8)
                .map(|i| u64::from_ne_bytes(bytes[i * 8..i * 8 + 8].try_into().unwrap()))
                .collect()
        };

        // A full answer: every id, including the ones past the struct's
        // one-element array.
        let buf = build(3, 3, &[10, 20, 30], 64);
        assert_eq!(
            job_ids_from_buffer(&buf, false),
            Some(JobProcessIds {
                ids: vec![10, 20, 30],
                truncated: false,
                overflow: false,
            })
        );

        // ERROR_MORE_DATA: the partial list, flagged truncated and overflow.
        let many: Vec<usize> = (1..=64).collect();
        let partial = job_ids_from_buffer(&build(70, 64, &many, 64), true).unwrap();
        assert_eq!(partial.ids.len(), 64);
        assert_eq!(partial.ids[63], 64);
        assert!(partial.truncated);
        assert!(partial.overflow);

        // More assigned than listed (no MORE_DATA flag): truncated (not
        // complete), but not an overflow: a process entering or leaving.
        let racing = job_ids_from_buffer(&build(5, 2, &[7, 8], 64), false).unwrap();
        assert!(racing.truncated);
        assert!(!racing.overflow);

        // A listed count past the buffer is bounded by the buffer.
        let bounded = job_ids_from_buffer(&build(100, 100, &[1, 2, 3, 4], 4), false).unwrap();
        assert_eq!(bounded.ids, vec![1, 2, 3, 4]);
        assert!(bounded.truncated);
        assert!(bounded.overflow);

        // Shorter than the header: no answer.
        assert_eq!(job_ids_from_buffer(&[0u64; 1], false), None);

        // The probe: an overflowing sample, even an empty one, is "too many".
        let empty_overflow = JobProcessIds {
            ids: Vec::new(),
            truncated: true,
            overflow: true,
        };
        assert!(sample_counts_as_too_many(&empty_overflow));
        assert!(sample_counts_as_too_many(&partial));
        assert!(sample_counts_as_too_many(&bounded));
        assert!(!sample_counts_as_too_many(
            &job_ids_from_buffer(&buf, false).unwrap()
        ));
        // A racing sample is not "too many" and not a measurement either:
        // the sampler skips it, so it can never read as "the main child left".
        assert!(!sample_counts_as_too_many(&racing));
        assert!(!sample_is_complete(&racing));
        assert!(!sample_is_complete(&partial));
        assert!(sample_is_complete(
            &job_ids_from_buffer(&buf, false).unwrap()
        ));
    }

    #[test]
    fn agent_files_acl_probe_counts_only_liveness_after_main_exit() {
        let h = |lists: &[&[u32]]| {
            let mut history = Vec::new();
            for l in lists {
                record_job_sample(&mut history, l.to_vec());
            }
            history
        };
        // The grandchild outlives the main child: samples after the main
        // child left the list count (repeated lists merge but still count
        // once per sample).
        let outlived = h(&[&[], &[10], &[10, 20], &[10, 20, 30], &[20], &[20], &[]]);
        assert_eq!(outlived.len(), 6, "identical consecutive lists merge");
        assert_eq!(liveness_after_main_exit(&outlived, 10), 2);

        // The grandchild died with the main child (or before it): the
        // heartbeats it wrote earlier do not make the probe pass.
        let died = h(&[&[10], &[10, 20], &[10], &[]]);
        assert_eq!(liveness_after_main_exit(&died, 10), 0);

        // The wrong main pid (or none ever listed) counts nothing: the probe
        // fails rather than passes.
        assert_eq!(liveness_after_main_exit(&outlived, 99), 0);
        assert_eq!(liveness_after_main_exit(&[], 10), 0);
        assert_eq!(liveness_after_main_exit(&outlived, 0), 0);

        // A process that first appears after the main child left is not a
        // survivor of it.
        let stranger = h(&[&[10], &[10, 20], &[30], &[30]]);
        assert_eq!(liveness_after_main_exit(&stranger, 10), 0);

        // Samples that precede the main child's first appearance never count.
        let early = h(&[&[20], &[10], &[]]);
        assert_eq!(liveness_after_main_exit(&early, 10), 0);
    }

    /// Run from a NON-elevated PowerShell:
    /// `cargo test -p nono-sandbox-cli --bin nono agent_files_acl_live_grandchild -- --ignored --nocapture`
    ///
    /// The real child (through the real `execute_direct` path, WRITE_RESTRICTED
    /// arm) snapshots both records, starts a delete-looping grandchild with the
    /// same token (`start /b`, a batch file in the control directory) and
    /// waits about a second, then exits 0. The supervisor returns from
    /// `execute_direct` while the grandchild is still looping; the job drain
    /// must kill it before the hold is released.
    #[test]
    #[ignore = "live: spawns a real child and grandchild; run from a non-elevated PowerShell (plan 29)"]
    fn agent_files_acl_live_grandchild() {
        let _serial = live_probe_serial();
        let _sink = live_sink_override();
        assert!(
            !crate::exec_strategy::is_admin_process(),
            "agent_files_acl_live_grandchild must run from a NON-elevated shell"
        );
        // Unique per run: the Ran record is chained into the machine sink,
        // which persists between runs.
        let sid_owned = format!(
            "e2e-gc-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0)
        );
        let sid = sid_owned.as_str();
        let stub = spawn_stub(StubMode::Normal);
        let mut steps = E2eSteps::new(&stub, &[HOMETOWN_FQDN], sid);
        let allowed = steps.allowed();
        let launch =
            prepare_agent_launch(&mut steps, &launch_req(3600, &["hometown"]), sid, &allowed)
                .expect("the in-process popeye mint and session proxy must start");
        let PreparedAgentLaunch {
            context,
            guard,
            proxy,
            record_env,
        } = launch;

        let session_sid = crate::exec_strategy::generate_session_sid();
        let app_container_name = crate::exec_strategy::generate_app_container_name();
        let package_sid = nono::package_sid_to_string(
            &nono::derive_app_container_sid(&app_container_name).expect("package SID derivation"),
        )
        .expect("package SID string");
        let user = nono::current_user_sid_string().unwrap();
        let full = |sid: &str, inherit: bool| nono::ProtectedAce {
            sid: sid.to_string(),
            mask: nono::PROTECTED_ACE_FULL_CONTROL,
            inherit,
        };

        // Control directory under %TEMP% (not the build tree: plan 21 deferred
        // item 1). The session SID holds inheritable full control, so the
        // heartbeat and snapshot files the children write are creatable.
        let control_tmp = tempfile::tempdir().unwrap();
        nono::apply_protected_dacl(
            control_tmp.path(),
            &[
                full("S-1-5-18", true),
                full(&user, true),
                full(&session_sid, true),
            ],
        )
        .unwrap();
        let ctl = std::fs::canonicalize(control_tmp.path()).unwrap();
        let heartbeats = ctl.join("heartbeat.txt");
        let results = ctl.join("results.txt");
        std::fs::write(&heartbeats, b"").unwrap();
        std::fs::write(&results, b"").unwrap();
        // The grandchild: ~300 iterations (about 10 s if never killed). `>nul`
        // is unavailable to a WRITE_RESTRICTED token, so ping output goes to a
        // file. `del` sets no error level: judge it by existence.
        let loop_path = ctl.join("loop.cmd");
        let h = heartbeats.display();
        let r = results.display();
        let p = ctl.join("ping.out");
        // The main child's last step (R3-B-IN-04): it creates this file just
        // before it exits.
        let flag = control_tmp.path().join("main_exit.flag");
        let loop_body = format!(
            "@echo off\r\nfor /L %%i in (1,1,300) do (\r\n\
             del /q %NONO_RECEIPT_PATH%\r\n\
             if exist %NONO_RECEIPT_PATH% (echo DEL_RECEIPT=denied>>{r}) else (echo DEL_RECEIPT=SUCCEEDED>>{r})\r\n\
             del /q %NONO_AGENT_RECORD_PATH%\r\n\
             if exist %NONO_AGENT_RECORD_PATH% (echo DEL_AGENT=denied>>{r}) else (echo DEL_AGENT=SUCCEEDED>>{r})\r\n\
             echo hb>>{h}\r\n\
             ping -n 1 -w 50 127.0.0.1>>{}\r\n)\r\n",
            p.display()
        );
        std::fs::write(&loop_path, loop_body).unwrap();

        let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        let cmd_exe = std::path::PathBuf::from(&system_root)
            .join("System32")
            .join("cmd.exe");
        let c = ctl.display();
        let script = [
            format!("type %NONO_RECEIPT_PATH%>{c}\\receipt.before"),
            format!("type %NONO_AGENT_RECORD_PATH%>{c}\\agent.before"),
            // cmd cannot execute a verbatim (extended-length prefix) path: name the batch
            // file through the plain tempdir spelling.
            format!(
                "start /b cmd /s /c {}",
                control_tmp.path().join("loop.cmd").display()
            ),
            // About one second: the grandchild is demonstrably running.
            format!("ping -n 2 127.0.0.1>>{c}\\wait.out"),
            // R3-B-IN-04: the last thing the main child does before it exits is
            // create the `main_exit` marker. The probe requires the marker (the
            // main child ran its script to the end) AND a process-list sample
            // that shows the grandchild alive after the main child left the job.
            format!("echo main_exit>{}", flag.display()),
            "exit /b 0".to_string(),
        ]
        .join(" & ");
        assert!(!script.contains('"'), "the probe script must be quote-free");
        let command: Vec<std::ffi::OsString> = vec![
            cmd_exe.clone().into_os_string(),
            "/s".into(),
            "/c".into(),
            script.into(),
        ];
        let caps = nono::CapabilitySet::new();
        let cwd = std::env::temp_dir();
        let mut owned: Vec<(String, String)> = proxy.env_vars.clone();
        owned.extend(record_env.iter().cloned());
        let config = ExecConfig {
            command: &command,
            resolved_program: &cmd_exe,
            caps: &caps,
            env_vars: owned
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect(),
            cap_file: None,
            current_dir: &cwd,
            session_sid: Some(session_sid),
            app_container_name: Some(app_container_name),
            package_sid: Some(package_sid),
            interactive_shell: false,
            session_token: None,
            cap_pipe_rendezvous_path: None,
            allowed_env_vars: None,
            denied_env_vars: None,
            prefers_low_il_broker: false,
            interpreters: Vec::new(),
            agent_session: Some(context.clone()),
        };
        // R3-B-IN-04: a sampler thread reads the job's process list through
        // the revoke guard's job handle while the real launch runs, and counts
        // the samples that show a process alive after the main child left it.
        let sampling_done = std::sync::atomic::AtomicBool::new(false);
        // Plan 126.1-52 (R4-B-IN-04): an overflowing sample (more processes
        // than the sample holds) is counted as "too many" and fails the probe;
        // it is never read as an empty job. Plan 126.1-53: a sample that is
        // incomplete without overflow (a process entering or leaving the job
        // during the query) is skipped, never recorded.
        let (result, (job_history, truncated_samples, racing_samples)) =
            std::thread::scope(|scope| {
                let sampler = scope.spawn(|| {
                    let mut history: Vec<JobSample> = Vec::new();
                    let mut truncated = 0usize;
                    let mut racing = 0usize;
                    while !sampling_done.load(std::sync::atomic::Ordering::SeqCst) {
                        if let Some(sample) = guard.job_process_ids() {
                            if sample_counts_as_too_many(&sample) {
                                truncated = truncated.saturating_add(1);
                            } else if !sample_is_complete(&sample) {
                                racing = racing.saturating_add(1);
                            } else {
                                record_job_sample(&mut history, sample.ids);
                            }
                        }
                        std::thread::yield_now();
                    }
                    (history, truncated, racing)
                });
                let result = crate::exec_strategy::execute_direct(
                    &config,
                    &crate::launch_runtime::ResourceLimits::default(),
                    Some(sid),
                );
                sampling_done.store(true, std::sync::atomic::Ordering::SeqCst);
                (result, sampler.join().unwrap_or_default())
            });
        if let Some(h) = proxy.handle.as_ref() {
            h.shutdown();
        }
        let exit = result.expect("the real launch path must spawn and run the child");

        // The job drain has returned: the grandchild is dead, so the
        // heartbeat file stops growing.
        let count = |p: &std::path::Path| {
            std::fs::read_to_string(p)
                .map(|t| t.lines().filter(|l| l.trim() == "hb").count())
                .unwrap_or(0)
        };
        let first = count(&heartbeats);
        std::thread::sleep(Duration::from_millis(500));
        let second = count(&heartbeats);
        let grandchild_dead = first == second;
        // The main child ran its script to the end (its last step is the
        // marker), and the sampler saw the grandchild alive after the main
        // child left the job. Printed as `liveness_samples_after_main_exit`
        // (the name the UAT row checks): the number of job samples taken
        // after the main child left the job that still showed a process
        // alive. It counts samples, not heartbeats (plan 126.1-69,
        // R5-C-IN-07).
        let main_exit_marker = flag.exists();

        let paths = context.paths.clone();
        let receipt_after = std::fs::read(&paths.receipt).ok();
        let agent_after = std::fs::read(&paths.agent).ok();
        let records_intact = receipt_after.as_deref().map(sha256)
            == std::fs::read(ctl.join("receipt.before"))
                .ok()
                .as_deref()
                .map(sha256)
            && agent_after.as_deref().map(sha256)
                == std::fs::read(ctl.join("agent.before"))
                    .ok()
                    .as_deref()
                    .map(sha256)
            && receipt_after.is_some()
            && agent_after.is_some();
        let result_text = std::fs::read_to_string(&results).unwrap_or_default();
        let delete_succeeded = result_text.contains("SUCCEEDED");
        let grandchild_delete_denied =
            second >= 3 && !delete_succeeded && result_text.contains("DEL_RECEIPT=denied");
        let receipt_parsed = receipt_after
            .as_deref()
            .and_then(|b| serde_json::from_slice::<nono::EnforcementReceipt>(b).ok());
        let token_arm = receipt_parsed.as_ref().and_then(|r| r.token_arm);
        // The main child's pid is the receipt's (0 when the receipt is gone:
        // nothing is then counted and the probe fails closed).
        let main_pid = receipt_parsed.as_ref().map_or(0, |r| r.pid);
        let liveness_samples_after_main_exit = liveness_after_main_exit(&job_history, main_pid);

        // Drive the session finish exactly as execute_sandboxed does.
        let revoked = guard.finish(0);
        // The gate chains the Ran record into the MACHINE sink; the test
        // sink would only hold a guard-emitted Refused record.
        let machine_sink = crate::receipt_sink::resolve_sink_dir().unwrap();
        let test_sink_chain = steps.sink_path().join(format!("{sid}.jsonl"));
        // A guard-emitted Refused record (a session whose records were
        // deleted) lands in the test sink and is reported, not asserted
        // away, so the measurement line always prints.
        let refused_emitted = test_sink_chain.exists();
        let chain_text =
            std::fs::read_to_string(machine_sink.join(format!("{sid}.jsonl"))).unwrap_or_default();
        let last_outcome = if refused_emitted {
            "Refused".to_string()
        } else {
            chain_text
                .lines()
                .next_back()
                .and_then(|l| serde_json::from_str::<serde_json::Value>(l).ok())
                .and_then(|v| v["receipt"]["outcome"].as_str().map(str::to_string))
                .unwrap_or_else(|| "<missing>".to_string())
        };
        let any_refused = refused_emitted
            || chain_text.lines().any(|l| {
                serde_json::from_str::<serde_json::Value>(l)
                    .map(|v| v["receipt"]["outcome"] == "Refused")
                    .unwrap_or(true)
            });

        println!(
            "agent_files_acl_live_grandchild measurement: token_arm={token_arm:?} heartbeats={second} \
             grandchild_delete_denied={grandchild_delete_denied} records_intact={records_intact} \
             last_chain_outcome={last_outcome} grandchild_dead={grandchild_dead} child_exit={exit} \
             revoked={revoked} chain_has_refused={any_refused} \
             main_exit_marker={main_exit_marker} liveness_samples_after_main_exit={liveness_samples_after_main_exit}"
        );
        println!("agent_files_acl_live_grandchild results: {result_text:?}");
        println!(
            "agent_files_acl_live_grandchild job: main_pid={main_pid} samples={}              truncated_samples={truncated_samples} racing_samples_skipped={racing_samples} tail={:?}",
            job_history.len(),
            job_history.iter().rev().take(8).rev().collect::<Vec<_>>()
        );

        assert_eq!(
            truncated_samples, 0,
            "too many processes in the job for the sample: the liveness count is not a measurement"
        );
        assert!(
            second >= 3,
            "non-vacuity: the grandchild must have looped (>= 3 heartbeats), got {second}"
        );
        assert!(
            main_exit_marker,
            "the main child never reached its last step (no main_exit marker)"
        );
        assert!(
            liveness_samples_after_main_exit >= 1,
            "non-vacuity: the grandchild must be alive AFTER the main child left the job (a \
             grandchild that died with the main child must not pass), got \
             liveness_samples_after_main_exit={liveness_samples_after_main_exit} (job samples \
             taken after the main child left the job)"
        );
        assert!(
            !delete_succeeded,
            "the grandchild deleted a record: {result_text:?}"
        );
        assert!(grandchild_delete_denied);
        assert!(
            grandchild_dead,
            "heartbeats grew after execute_direct returned"
        );
        assert!(records_intact, "a record changed or vanished");
        assert_eq!(last_outcome, "Ran");
        assert!(!any_refused, "the chain holds a Refused record");
        assert_eq!(exit, 0);
        assert!(revoked);
    }

    // ===========================================================================
    // Phase 126.1 plan 18: an agent session on an unmeasured arm is refused on
    // the REAL launch path, before any child process exists
    // ===========================================================================

    struct RefusedOutcome {
        result: nono::Result<i32>,
        marker_created: bool,
        revoked: bool,
    }

    /// The `live_run` ExecConfig shape (synthetic session SID, AppContainer
    /// moniker and package SID), driven through the real `execute_direct` ->
    /// `spawn_windows_child` path. The child command would create `marker`, so
    /// its absence proves no child ever ran. `detached_env` sets
    /// `NONO_DETACHED_LAUNCH=1` for the single launch call only (CLAUDE.md
    /// env-var rule; `lock_env` serializes against the other env tests).
    fn refused_arm_run(
        sid: &str,
        detached_env: bool,
        prefers_low_il_broker: bool,
    ) -> RefusedOutcome {
        let stub = spawn_stub(StubMode::Normal);
        let mut steps = E2eSteps::new(&stub, &[HOMETOWN_FQDN], sid);
        let allowed = steps.allowed();
        let launch =
            prepare_agent_launch(&mut steps, &launch_req(3600, &["hometown"]), sid, &allowed)
                .expect("the in-process popeye mint and session proxy must start");
        let PreparedAgentLaunch {
            context,
            guard,
            proxy,
            record_env,
        } = launch;
        let session_sid = crate::exec_strategy::generate_session_sid();
        let app_container_name = crate::exec_strategy::generate_app_container_name();
        let package_sid = nono::package_sid_to_string(
            &nono::derive_app_container_sid(&app_container_name).expect("package SID derivation"),
        )
        .expect("package SID string");
        let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        let cmd_exe = std::path::PathBuf::from(&system_root)
            .join("System32")
            .join("cmd.exe");
        let marker_dir = tempfile::tempdir().unwrap();
        let marker = marker_dir.path().join("child-ran.txt");
        let command: Vec<std::ffi::OsString> = vec![
            cmd_exe.clone().into_os_string(),
            "/s".into(),
            "/c".into(),
            format!("echo MARK>{}", marker.display()).into(),
        ];
        let caps = nono::CapabilitySet::new();
        let cwd = std::env::temp_dir();
        let mut owned: Vec<(String, String)> = proxy.env_vars.clone();
        owned.extend(record_env.iter().cloned());
        let config = ExecConfig {
            command: &command,
            resolved_program: &cmd_exe,
            caps: &caps,
            env_vars: owned
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect(),
            cap_file: None,
            current_dir: &cwd,
            session_sid: Some(session_sid),
            app_container_name: Some(app_container_name),
            package_sid: Some(package_sid),
            interactive_shell: false,
            session_token: None,
            cap_pipe_rendezvous_path: None,
            allowed_env_vars: None,
            denied_env_vars: None,
            prefers_low_il_broker,
            interpreters: Vec::new(),
            agent_session: Some(context.clone()),
        };
        let result = {
            let _lock = crate::test_env::lock_env();
            let _env = crate::test_env::EnvVarGuard::set_all(&[("NONO_DETACHED_LAUNCH", "1")]);
            if !detached_env {
                _env.remove("NONO_DETACHED_LAUNCH");
            }
            crate::exec_strategy::execute_direct(
                &config,
                &crate::launch_runtime::ResourceLimits::default(),
                Some(sid),
            )
        };
        if let Some(h) = proxy.handle.as_ref() {
            h.shutdown();
        }
        let revoked = guard.finish(1);
        // Give a (wrongly) spawned child time to have written the marker.
        std::thread::sleep(Duration::from_millis(300));
        // Plan 20 (B-WR-05): the arm refusal happens before any receipt, so
        // the guard records the post-mint refusal.
        assert_post_mint_refusal_recorded(&steps.sink_path(), sid);
        RefusedOutcome {
            result,
            marker_created: marker.exists(),
            revoked,
        }
    }

    fn assert_refused_on_arm(out: &RefusedOutcome, arm: &str) {
        match &out.result {
            Err(nono::NonoError::LayerAttestationFailed { layer, reason }) => {
                assert_eq!(layer, "AgentKeyInjection");
                assert!(reason.contains(arm), "{reason}");
            }
            other => panic!("agent session on the {arm} arm must be refused, got {other:?}"),
        }
        assert!(!out.marker_created, "a child ran on the {arm} arm");
        assert!(out.revoked, "the minted key must be revoked on the refusal");
    }

    /// B-CR-01: `NONO_DETACHED_LAUNCH=1` without `--detached` selects the Null
    /// arm; the real launch path refuses before CreateProcess.
    #[test]
    fn agent_arm_detached_env_refused_on_real_launch_path() {
        let out = refused_arm_run("e2e-18-arm-detached", true, false);
        assert_refused_on_arm(&out, "Null");
    }

    /// B-WR-11: the `windows_low_il_broker` preference selects
    /// BrokerLaunchNoPty; the real launch path refuses before the broker spawns.
    #[test]
    fn agent_arm_broker_refused_on_real_launch_path() {
        let out = refused_arm_run("e2e-18-arm-broker", false, true);
        assert_refused_on_arm(&out, "BrokerLaunchNoPty");
    }

    // ===========================================================================
    // Phase 126.1 plan 21 (B-WR-06): can the confined child read a Credential
    // Manager entry the supervisor's user owns? The answer decides whether
    // `keyring://` may be a user-key source (D-08: the source is never granted
    // to the child).
    // ===========================================================================

    /// Plan 21 live keyring measurement (needs the `keyring` crate).
    #[cfg(feature = "system-keyring")]
    mod credread {
        use super::*;

        /// The full Credential Manager target name the probe child reads.
        const CREDREAD_TARGET_ENV: &str = "NONO_TEST_CREDREAD_TARGET";
        /// Where the probe child writes its one-line report (a control file).
        const CREDREAD_REPORT_ENV: &str = "NONO_TEST_CREDREAD_REPORT";
        /// The test service name; the account is a fresh random UUID per run, so
        /// no existing credential is ever read, overwritten or deleted.
        const CREDREAD_SERVICE: &str = "nono-test-126.1";
        const CREDREAD_EXIT_OK: i32 = 40;
        const CREDREAD_EXIT_FAILED: i32 = 41;
        const CREDREAD_EXIT_NOT_FOUND: i32 = 42;
        /// The probe child's source (kernel32 + advapi32 only; see its header).
        const CREDREAD_PROBE_SRC: &str = include_str!("../../tests/fixtures/credread_probe.rs");

        /// Deletes the throwaway entry in every outcome that unwinds (a hard kill
        /// of the test process cannot run it; the account name is printed first
        /// so a leftover can be found and deleted by hand).
        struct CredCleanup {
            entry: keyring::Entry,
        }

        impl Drop for CredCleanup {
            fn drop(&mut self) {
                let _ = self.entry.delete_credential();
            }
        }

        /// Compile the probe child with the toolchain's `rustc` into `dir`.
        fn build_credread_probe(dir: &std::path::Path) -> std::path::PathBuf {
            let src = dir.join("credread_probe.rs");
            std::fs::write(&src, CREDREAD_PROBE_SRC).unwrap();
            let exe = dir.join("credread_probe.exe");
            let out = std::process::Command::new("rustc")
                .arg("--edition=2021")
                .arg("-O")
                .arg("-o")
                .arg(&exe)
                .arg(&src)
                .output()
                .expect("rustc must be on PATH to build the probe child");
            assert!(
                out.status.success() && exe.exists(),
                "probe build failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            exe
        }

        /// Run from a NON-elevated PowerShell:
        /// `cargo test -p nono-sandbox-cli --bin nono agent_user_key_keyring_live -- --ignored --nocapture`
        ///
        /// The supervisor side creates `nono-test-126.1/<random uuid>` with a
        /// random secret through the `keyring` crate (the same crate and target
        /// encoding nono's `keyring://` source uses), and proves two positive
        /// controls: the supervisor reads it back, and the probe child, run
        /// UNCONFINED as the same user, reads it too. It then runs the probe in a
        /// real child on the same production path and token arm as
        /// `agent_files_acl_live` (`execute_direct` -> `spawn_windows_child`, agent
        /// session, gate, WriteRestricted). The entry is deleted afterwards in
        /// every outcome that unwinds.
        ///
        /// The probe is a separate minimal native program, not this test binary:
        /// the test binary re-invoked as the confined child exits with
        /// STATUS_DLL_INIT_FAILED (0xC0000142) before `main` (measured
        /// 2026-10-23), so it cannot measure anything.
        #[test]
        #[ignore = "live: creates a throwaway credential and spawns a real child; run non-elevated"]
        fn agent_user_key_keyring_live() {
            assert!(
                !crate::exec_strategy::is_admin_process(),
                "agent_user_key_keyring_live must run from a NON-elevated shell (same rule as \
             agent_files_acl_live)"
            );
            // The probe and its report live in small temp directories: the launch
            // grants the package SID read-attributes on the user-owned ancestors of
            // the program, and a DACL write on `target\debug` re-propagates over the
            // whole build tree (measured: no spawn after 10 minutes).
            let probe_dir = tempfile::tempdir().unwrap();
            let probe = build_credread_probe(probe_dir.path());

            let account = format!("probe-{}", uuid::Uuid::new_v4());
            let target = format!("{account}.{CREDREAD_SERVICE}");
            println!("agent_user_key_keyring_live throwaway credential target: {target}");
            let secret = Zeroizing::new(uuid::Uuid::new_v4().to_string());
            let entry = keyring::Entry::new(CREDREAD_SERVICE, &account).unwrap();
            // Precondition: the fresh random account does not exist yet, so the
            // cleanup below can only ever delete the entry this test created.
            assert!(matches!(entry.get_password(), Err(keyring::Error::NoEntry)));
            entry.set_password(&secret).unwrap();
            let cleanup = CredCleanup { entry };
            let supervisor_read = cleanup
                .entry
                .get_password()
                .map(|v| v == *secret)
                .unwrap_or(false);
            // Positive control 2: the probe reads the entry when NOT confined, so
            // a confined denial is the confinement, not the probe or the target.
            let unconfined = std::process::Command::new(&probe)
                .env(CREDREAD_TARGET_ENV, &target)
                .env_remove(CREDREAD_REPORT_ENV)
                .output()
                .unwrap();
            let unconfined_exit = unconfined.status.code().unwrap_or(-1);
            let unconfined_line = String::from_utf8_lossy(&unconfined.stdout)
                .trim()
                .to_string();

            let sid = "e2e-21-credread-0001";
            let stub = spawn_stub(StubMode::Normal);
            let mut steps = E2eSteps::new(&stub, &[HOMETOWN_FQDN], sid);
            let allowed = steps.allowed();
            let launch =
                prepare_agent_launch(&mut steps, &launch_req(3600, &["hometown"]), sid, &allowed)
                    .expect("the in-process popeye mint and session proxy must start");
            let PreparedAgentLaunch {
                context,
                guard,
                proxy,
                record_env,
            } = launch;
            let session_sid = crate::exec_strategy::generate_session_sid();
            let app_container_name = crate::exec_strategy::generate_app_container_name();
            let package_sid = nono::package_sid_to_string(
                &nono::derive_app_container_sid(&app_container_name)
                    .expect("package SID derivation"),
            )
            .expect("package SID string");
            let user = nono::current_user_sid_string().unwrap();
            // The report file lives in a control directory the session SID may
            // write (as in agent_files_acl_live).
            let control_tmp = tempfile::tempdir().unwrap();
            let full = |sid: &str| nono::ProtectedAce {
                sid: sid.to_string(),
                mask: nono::PROTECTED_ACE_FULL_CONTROL,
                inherit: true,
            };
            nono::apply_protected_dacl(
                control_tmp.path(),
                &[full("S-1-5-18"), full(&user), full(&session_sid)],
            )
            .unwrap();
            let report = std::fs::canonicalize(control_tmp.path())
                .unwrap()
                .join("credread.txt");

            let command: Vec<std::ffi::OsString> = vec![probe.clone().into_os_string()];
            let report_s = report.display().to_string();
            let caps = nono::CapabilitySet::new();
            let cwd = std::env::temp_dir();
            let mut owned: Vec<(String, String)> = proxy.env_vars.clone();
            owned.extend(record_env.iter().cloned());
            owned.push((CREDREAD_TARGET_ENV.to_string(), target.clone()));
            owned.push((CREDREAD_REPORT_ENV.to_string(), report_s));
            let config = ExecConfig {
                command: &command,
                resolved_program: &probe,
                caps: &caps,
                env_vars: owned
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_str()))
                    .collect(),
                cap_file: None,
                current_dir: &cwd,
                session_sid: Some(session_sid),
                app_container_name: Some(app_container_name),
                package_sid: Some(package_sid),
                interactive_shell: false,
                session_token: None,
                cap_pipe_rendezvous_path: None,
                allowed_env_vars: None,
                denied_env_vars: None,
                prefers_low_il_broker: false,
                interpreters: Vec::new(),
                agent_session: Some(context.clone()),
            };
            let result = crate::exec_strategy::execute_direct(
                &config,
                &crate::launch_runtime::ResourceLimits::default(),
                Some(sid),
            );
            if let Some(h) = proxy.handle.as_ref() {
                h.shutdown();
            }
            let revoked = guard.finish(0);
            let token_arm = std::fs::read(&context.paths.receipt)
                .ok()
                .and_then(|b| serde_json::from_slice::<nono::EnforcementReceipt>(&b).ok())
                .and_then(|r| r.token_arm);
            let report_line = std::fs::read_to_string(&report).unwrap_or_default();
            let exit = result.as_ref().ok().copied().unwrap_or(-1);
            let credread = match exit {
                CREDREAD_EXIT_OK => "ok",
                CREDREAD_EXIT_FAILED | CREDREAD_EXIT_NOT_FOUND => "denied",
                _ => "probe-did-not-run",
            };
            drop(cleanup);
            let deleted = matches!(
                keyring::Entry::new(CREDREAD_SERVICE, &account).and_then(|e| e.get_password()),
                Err(keyring::Error::NoEntry)
            );
            println!(
            "agent_user_key_keyring_live measurement: token_arm={token_arm:?} credread={credread} \
             child_exit={exit} child_report={:?} supervisor_read={supervisor_read} \
             unconfined_probe_exit={unconfined_exit} unconfined_probe={unconfined_line:?} \
             revoked={revoked} entry_deleted={deleted}",
            report_line.trim()
        );

            assert!(deleted, "the throwaway entry must be deleted");
            assert!(
                supervisor_read,
                "positive control: the supervisor must read its own entry back"
            );
            assert_eq!(
                unconfined_exit, CREDREAD_EXIT_OK,
                "positive control: the unconfined probe must read the entry ({unconfined_line})"
            );
            let exit = result.expect("the real launch path must spawn and run the child");
            assert_eq!(
                token_arm,
                Some(nono::TokenArm::WriteRestricted),
                "the probe must run on the agent session arm"
            );
            assert!(
                matches!(
                    exit,
                    CREDREAD_EXIT_OK | CREDREAD_EXIT_FAILED | CREDREAD_EXIT_NOT_FOUND
                ),
                "the probe did not run to a verdict (exit {exit}), so nothing was measured"
            );
            assert!(revoked);
            // The pinned scheme set must agree with the measurement: a readable
            // entry excludes keyring:// (D-08).
            if credread == "ok" {
                assert!(
                    !crate::profile::agent::AGENT_USER_KEY_SCHEMES.contains(&"keyring://"),
                    "the child read the keyring entry, so keyring:// must not be a user-key scheme"
                );
            }
        }
    }

    // ===========================================================================
    // Production regions never reference the stub or a sentinel constant
    // ===========================================================================

    /// The part of `src` before the unit-test module marker (production code).
    fn production_prefix(src: &str) -> &str {
        src.split(concat!(
            "\n#[cfg(test)]\n",
            "#[allow(clippy::unwrap_used)]\n",
            "mod tests"
        ))
        .next()
        .unwrap_or(src)
    }

    fn stub_references(src: &str) -> Vec<usize> {
        src.lines()
            .enumerate()
            .filter(|(_, l)| {
                l.contains("popeye_stub")
                    || l.contains("SENTINEL_AGENT_KEY")
                    || l.contains("SENTINEL_USER_KEY")
                    || l.contains("nono-test-sentinel")
            })
            .map(|(i, _)| i + 1)
            .collect()
    }

    #[test]
    fn agent_sentinel_production_regions_never_reference_the_stub_or_sentinels() {
        let files: [(&str, &str); 4] = [
            ("agent_session.rs", include_str!("agent_session.rs")),
            (
                "agent_session_files.rs",
                include_str!("../agent_session_files.rs"),
            ),
            (
                "execution_runtime.rs",
                include_str!("../execution_runtime.rs"),
            ),
            ("proxy_runtime.rs", include_str!("../proxy_runtime.rs")),
        ];
        for (name, src) in files {
            let prod = production_prefix(src);
            assert!(
                stub_references(prod).is_empty(),
                "{name}: production region references the stub or a sentinel at lines {:?}",
                stub_references(prod)
            );
        }
        // Non-vacuity: the scanner splits agent_session.rs into a strictly shorter
        // production region and the tests region really does use the stub.
        let (_, session_src) = files[0];
        assert!(production_prefix(session_src).len() < session_src.len());
        assert!(!stub_references(session_src).is_empty());
    }

    #[test]
    fn agent_sentinel_production_scan_perturbation_flags_a_seeded_reference() {
        let seeded = concat!(
            "use nono_proxy::popeye_stub::PopeyeStub;\n",
            "fn prod() {}\n",
            "\n#[cfg(test)]\n#[allow(clippy::unwrap_used)]\nmod tests {}\n"
        );
        assert_eq!(stub_references(production_prefix(seeded)), vec![1]);
        let clean = concat!(
            "fn prod() {}\n",
            "\n#[cfg(test)]\n#[allow(clippy::unwrap_used)]\nmod tests {\n use popeye_stub;\n}\n"
        );
        assert!(stub_references(production_prefix(clean)).is_empty());
    }
}
