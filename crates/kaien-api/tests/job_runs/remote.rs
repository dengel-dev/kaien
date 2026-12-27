use super::*;

#[tokio::test]
async fn placement_must_match_an_enrolled_key_before_review() {
    let h = TestHarness::new();
    let mut remote = spec();
    remote["placement"] = json!({"server_id": uuid::Uuid::new_v4(), "agent_key":"ab".repeat(32)});
    let (status, _) = request(&h, "POST", "/api/jobs", remote, true).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(h.state.db.list_job_runs().unwrap().is_empty());
}

// A real HTTP boundary with a durable agent ledger. Lose the response *after*
// acceptance, rather than simulating a refused connection before dispatch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_remote_start_ack_reconciles_the_original_run_without_redispatch() {
    use axum::{extract::State, routing::post, Json, Router};
    use chrono::Utc;
    use kaien_state::{
        models::{Server, ServerStatus},
        receipts::ReceiptSigner,
        remote_jobs::{JobAction, JobRequest, SignedJob},
        StateStore,
    };
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    use uuid::Uuid;

    #[derive(Clone)]
    struct Agent {
        signer: Arc<ReceiptSigner>,
        db: StateStore,
        starts: Arc<AtomicUsize>,
    }
    async fn dispatch(
        State(agent): State<Agent>,
        Json(req): Json<JobRequest>,
    ) -> Result<Json<SignedJob>, StatusCode> {
        if req.action == JobAction::Probe {
            return Ok(Json(
                SignedJob::signed_observation(
                    kaien_state::remote_jobs::JobObservation {
                        request: req,
                        status: JobStatus::Planned,
                        exit_code: None,
                        logs: String::new(),
                    },
                    &agent.signer,
                )
                .unwrap(),
            ));
        }
        if req.action == JobAction::Start {
            agent.starts.fetch_add(1, Ordering::SeqCst);
            assert!(agent.db.accept_agent_job(&req, &agent.signer).unwrap());
            assert!(agent.db.claim_job_run(req.id).unwrap());
            assert!(agent.db.mark_job_running(req.id, "remote-only").unwrap());
            // Drop this HTTP stream before response headers reach the controller.
            panic!("simulated lost start acknowledgement");
        }
        assert_eq!(req.action, JobAction::Observe);
        let run = agent.db.get_job_run(req.id).unwrap().unwrap();
        Ok(Json(SignedJob::sign(req, &run, &agent.signer).unwrap()))
    }

    let h = TestHarness::new();
    let signer =
        Arc::new(ReceiptSigner::load_or_create(&h.state.config.data_dir.join("host.key")).unwrap());
    let agent = Agent {
        signer: signer.clone(),
        db: StateStore::open(h.state.config.data_dir.join("host.db")).unwrap(),
        starts: Arc::default(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_id = Uuid::new_v4();
    let key = kaien_state::crypto::decode_encryption_key(&h.state.config.encryption_key).unwrap();
    let db = &h.state.db;
    db.add_server(&Server {
        id: server_id,
        name: "agent-east".into(),
        hostname: "127.0.0.1".into(),
        agent_url: format!("http://{addr}"),
        agent_token: kaien_state::crypto::encrypt_secret("synthetic-test-agent-token", &key)
            .unwrap(),
        status: ServerStatus::Online { latency_ms: 1 },
        last_seen: Some(Utc::now()),
        created_at: Utc::now(),
    })
    .unwrap();
    db.pin_agent_key(server_id, Some(&signer.key_id())).unwrap();
    async fn identity(
        State(agent): State<Agent>,
        Json(probe): Json<kaien_state::fleet::FleetObservationRequest>,
    ) -> Json<kaien_state::fleet::SignedFleetObservation> {
        Json(
            kaien_state::fleet::SignedFleetObservation::sign(
                &probe,
                "test",
                Default::default(),
                &agent.signer,
            )
            .unwrap(),
        )
    }
    let router = Router::new()
        .route("/observe", post(identity))
        .route("/jobs", post(dispatch))
        .with_state(agent.clone());
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut manifest = spec();
    manifest["placement"] = json!({"server_id":server_id,"agent_key":signer.key_id()});
    for (field, grant) in [
        ("secrets", json!(["PROTECTED"])),
        ("volumes", json!([{"name":"data","mount_path":"/data"}])),
    ] {
        let mut denied = manifest.clone();
        denied[field] = grant;
        assert_eq!(
            request(&h, "POST", "/api/jobs", denied, true).await.0,
            StatusCode::BAD_REQUEST
        );
    }
    let (status, body) = request(&h, "POST", "/api/jobs", manifest, true).await;
    assert_eq!(status, StatusCode::CREATED);
    let plan: JobRun = serde_json::from_slice(&body).unwrap();
    let start = format!("/api/jobs/{}/start", plan.id);
    let (status, body) = request(&h, "POST", &start, json!({"confirm":true}), true).await;
    assert_eq!(status, StatusCode::OK);
    let lost: JobRun = serde_json::from_slice(&body).unwrap();
    assert_eq!(lost.status, JobStatus::Unknown);
    assert!(lost.finished_at.is_none() && lost.last_observed_at.is_none());
    assert_eq!(
        request(&h, "POST", &start, json!({"confirm":true}), true)
            .await
            .0,
        StatusCode::CONFLICT
    );
    kaien_orchestrator::jobs::reconcile(db, &h.state.docker, true, &key)
        .await
        .unwrap();
    assert_eq!(
        db.get_job_run(plan.id).unwrap().unwrap().status,
        JobStatus::Unknown
    );
    kaien_orchestrator::remote_jobs::reconcile(db, &key)
        .await
        .unwrap();
    let found = db.get_job_run(plan.id).unwrap().unwrap();
    assert_eq!(found.status, JobStatus::Running);
    assert_eq!(found.spec, plan.spec);
    let receipt = found.last_observation.as_ref().unwrap();
    assert_eq!(receipt.observation.request.id, plan.id);
    receipt.verify(&receipt.observation.request).unwrap();
    let (_, response) = request(&h, "GET", "/api/jobs", json!({}), true).await;
    let summaries: Vec<JobRun> = serde_json::from_slice(&response).unwrap();
    assert!(summaries[0].last_observation.is_none());
    assert!(summaries[0].message.is_none());
    let mut stale = found.clone();
    stale.flag_stale_observation(found.last_observed_at.unwrap() + chrono::Duration::seconds(60));
    assert!(stale.message.unwrap().contains("Stale remote observation"));
    assert_eq!(stale.status, JobStatus::Running);
    assert_eq!(stale.last_observation.unwrap().signature, receipt.signature);
    let running = agent.db.get_job_run(plan.id).unwrap().unwrap();
    let poll = db.remote_request(&plan, JobAction::Observe).unwrap();
    let mut forged = SignedJob::sign(poll.clone(), &running, &signer).unwrap();
    forged.observation.logs.push_str("tampered");
    assert!(db.record_remote_job(&poll, &forged).is_err());
    let other_key =
        ReceiptSigner::load_or_create(&h.state.config.data_dir.join("other-signing.key")).unwrap();
    assert!(agent.db.accept_agent_job(&poll, &other_key).is_err());
    db.pin_agent_key(server_id, None).unwrap();
    kaien_orchestrator::remote_jobs::reconcile(db, &key)
        .await
        .unwrap();
    let revoked = db.get_job_run(plan.id).unwrap().unwrap();
    assert_eq!(revoked.status, JobStatus::Unknown);
    assert_eq!(revoked.last_observed_at, found.last_observed_at);
    assert!(revoked.finished_at.is_none());
    db.pin_agent_key(server_id, Some(&other_key.key_id()))
        .unwrap();
    assert_eq!(
        request(
            &h,
            "POST",
            "/api/jobs",
            serde_json::to_value(&plan.spec).unwrap(),
            true
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    db.pin_agent_key(server_id, None).unwrap();
    db.pin_agent_key(server_id, Some(&signer.key_id())).unwrap();
    kaien_orchestrator::remote_jobs::reconcile(db, &key)
        .await
        .unwrap();
    assert_eq!(
        db.get_job_run(plan.id).unwrap().unwrap().status,
        JobStatus::Running
    );
    assert!(found.last_observed_at.is_some() && found.container_id.is_none());
    assert_eq!(agent.starts.load(Ordering::SeqCst), 1);
    assert_eq!(agent.db.list_job_runs().unwrap().len(), 1);
    task.abort();
}

// Separate SQLite files model the authority of each machine, including the
// controller's ability to replace a worker only after the old host confirms stop.
#[test]
fn disconnected_worker_blocks_replacement_and_preserves_generation_on_rollback() {
    use chrono::{Duration, Utc};
    use kaien_state::{
        job_workers::WorkerSpec,
        models::{Server, ServerStatus},
        receipts::ReceiptSigner,
        remote_jobs::{JobAction, SignedJob},
        StateStore,
    };
    use uuid::Uuid;
    let h = TestHarness::new();
    let dir = &h.state.config.data_dir;
    let signer = ReceiptSigner::load_or_create(&dir.join("worker-host.key")).unwrap();
    let agent_path = dir.join("worker-host.db");
    let agent = StateStore::open(&agent_path).unwrap();
    let host = Uuid::new_v4();
    let now = Utc::now();
    let db = &h.state.db;
    db.add_server(&Server {
        id: host,
        name: "test-peer".into(),
        hostname: "127.0.0.1".into(),
        agent_url: "http://127.0.0.1:12121".into(),
        agent_token: "unused".into(),
        status: ServerStatus::Online { latency_ms: 1 },
        last_seen: Some(now),
        created_at: now,
    })
    .unwrap();
    db.pin_agent_key(host, Some(&signer.key_id())).unwrap();
    let mut manifest = spec();
    manifest["placement"] = json!({"server_id":host,"agent_key":signer.key_id()});
    let target = WorkerSpec {
        job: serde_json::from_value(manifest.clone()).unwrap(),
        restart_limit: 2,
        restart_backoff_secs: 5,
    };
    let w = db.create_job_worker(&target, now).unwrap();
    let w = db
        .set_job_worker_enabled(w.id, w.generation, true, now)
        .unwrap()
        .unwrap();
    let first = db.tick_job_workers(now).unwrap().start[0];
    let plan = db.get_job_run(first).unwrap().unwrap();
    assert!(db.claim_remote_job(&plan).unwrap());
    assert!(!db.claim_remote_job(&plan).unwrap());
    let original = db.remote_request(&plan, JobAction::Start).unwrap();
    assert!(agent.accept_agent_job(&original, &signer).unwrap());
    assert!(agent.is_worker_run(first).unwrap());
    assert!(agent.claim_job_run(first).unwrap());
    assert!(agent.mark_job_running(first, "worker").unwrap());
    // Simulate process restart: duplicate delivery is still read-only.
    drop(agent);
    let agent = StateStore::open(&agent_path).unwrap();
    assert!(!agent.accept_agent_job(&original, &signer).unwrap());
    assert!(db
        .tick_job_workers(now + Duration::hours(2))
        .unwrap()
        .start
        .is_empty());
    let mut replacement = target.clone();
    replacement.job.command.push("--new".into());
    let next = db
        .update_job_worker(w.id, w.generation, &replacement, now)
        .unwrap()
        .unwrap();
    let actions = db.tick_job_workers(now).unwrap();
    assert!(actions.start.is_empty());
    assert_eq!(actions.stop, vec![first]);
    assert!(db.request_job_stop(first).unwrap());
    let rolled = db
        .rollback_job_worker(w.id, next.generation, now)
        .unwrap()
        .unwrap();
    assert_eq!(rolled.spec, target);
    // A reply from a different poll or generation cannot release the old slot.
    let stop = db.remote_request(&plan, JobAction::Stop).unwrap();
    let running = agent.get_job_run(first).unwrap().unwrap();
    let ack = SignedJob::sign(original.clone(), &running, &signer).unwrap();
    assert!(ack.verify(&stop).is_err());
    let mut wrong = original.clone();
    wrong.worker.as_mut().unwrap().generation += 1;
    assert!(ack.verify(&wrong).is_err());
    assert!(agent.accept_agent_job(&wrong, &signer).is_err());
    assert!(db.tick_job_workers(now).unwrap().start.is_empty());
    assert!(agent.request_job_stop(first).unwrap());
    assert!(agent
        .finish_job_run(
            first,
            JobStatus::Stopping,
            JobStatus::Cancelled,
            None,
            None,
            "closed"
        )
        .unwrap());
    let ended = agent.get_job_run(first).unwrap().unwrap();
    let proof = SignedJob::sign(stop.clone(), &ended, &signer).unwrap();
    db.pin_agent_key(host, None).unwrap();
    assert!(!db.record_remote_job(&stop, &proof).unwrap());
    assert!(db.tick_job_workers(now).unwrap().start.is_empty());
    db.pin_agent_key(host, Some(&signer.key_id())).unwrap();
    let fresh = db.remote_request(&plan, JobAction::Stop).unwrap();
    let proof = SignedJob::sign(fresh.clone(), &ended, &signer).unwrap();
    assert!(db.record_remote_job(&fresh, &proof).unwrap());
    assert!(!db.record_remote_job(&fresh, &proof).unwrap());
    let actions = db.tick_job_workers(now).unwrap();
    assert!(actions.start.is_empty());
    let next_id = db.tick_job_workers(now).unwrap().start[0];
    let run = db.get_job_run(next_id).unwrap().unwrap();
    let replacement = db.remote_request(&run, JobAction::Start).unwrap();
    assert_ne!(next_id, first);
    assert_eq!(
        replacement.worker.as_ref().unwrap().generation,
        rolled.generation
    );
    assert_eq!(replacement.spec, target.job);
    assert!(agent.accept_agent_job(&replacement, &signer).unwrap());
    let mut stale = original;
    stale.id = Uuid::new_v4();
    assert!(agent.accept_agent_job(&stale, &signer).is_err());
}

#[test]
fn remote_schedule_does_not_retry_or_overlap_on_a_lost_ack() {
    use chrono::{Duration, Utc};
    use kaien_state::{
        job_schedules::ScheduleSpec,
        models::{Server, ServerStatus},
        receipts::ReceiptSigner,
    };
    let h = TestHarness::new();
    let host = uuid::Uuid::new_v4();
    let now = Utc::now();
    let signer =
        ReceiptSigner::load_or_create(&h.state.config.data_dir.join("scheduled.key")).unwrap();
    let db = &h.state.db;
    db.add_server(&Server {
        id: host,
        name: "clock".into(),
        hostname: "127.0.0.1".into(),
        agent_url: "http://127.0.0.1:12122".into(),
        agent_token: "unused".into(),
        status: ServerStatus::Online { latency_ms: 1 },
        last_seen: Some(now),
        created_at: now,
    })
    .unwrap();
    db.pin_agent_key(host, Some(&signer.key_id())).unwrap();
    let mut manifest = spec();
    manifest["placement"] = json!({"server_id":host,"agent_key":signer.key_id()});
    let s:ScheduleSpec=serde_json::from_value(json!({"name":"hourly","job":manifest,"cadence":{"kind":"interval","seconds":60},"missed":"catch_up_one","overlap":"queue_one","retry_limit":1,"retry_backoff_secs":15})).unwrap();
    let schedule = db.create_job_schedule(&s, now).unwrap();
    db.set_job_schedule_enabled(schedule.id, true, now).unwrap();
    let first = db.tick_job_schedules(now + Duration::seconds(60)).unwrap()[0];
    let plan = db.get_job_run(first).unwrap().unwrap();
    assert!(db.claim_remote_job(&plan).unwrap());
    assert!(db
        .tick_job_schedules(now + Duration::hours(1))
        .unwrap()
        .is_empty());
    assert_eq!(db.list_job_runs().unwrap().len(), 1);
    assert!(db.request_job_stop(first).unwrap());
    let agent = kaien_state::StateStore::open(h.state.config.data_dir.join("clock.db")).unwrap();
    let stop = db
        .remote_request(&plan, kaien_state::remote_jobs::JobAction::Stop)
        .unwrap();
    assert!(!agent.accept_agent_job(&stop, &signer).unwrap());
    let late = db
        .remote_request(&plan, kaien_state::remote_jobs::JobAction::Start)
        .unwrap();
    assert!(!agent.accept_agent_job(&late, &signer).unwrap());
    assert_eq!(
        agent.get_job_run(first).unwrap().unwrap().status,
        JobStatus::Cancelled
    );
}

// Use with an isolated, authenticated kaien-agent and Docker, never a production fleet.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a disposable enrolled Linux host and a local-only fault relay"]
async fn live_agent_disconnect_and_recovery() {
    use chrono::Utc;
    use kaien_state::{
        job_workers::WorkerSpec,
        models::{Server, ServerStatus},
    };
    use uuid::Uuid;
    let env = |name: &str| std::env::var(name).unwrap();
    let h = TestHarness::new();
    let host = Uuid::parse_str(&env("KAIEN_TEST_HOST_ID")).unwrap();
    let key = kaien_state::crypto::decode_encryption_key(&h.state.config.encryption_key).unwrap();
    let pin = env("KAIEN_TEST_HOST_KEY");
    let db = &h.state.db;
    let path = std::path::PathBuf::from(env("KAIEN_TEST_LAB"));
    let token = std::fs::read_to_string(path.join("token")).unwrap();
    db.add_server(&Server {
        id: host,
        name: "lab".into(),
        hostname: "127.0.0.1".into(),
        agent_url: "http://127.0.0.1:17777".into(),
        agent_token: kaien_state::crypto::encrypt_secret(token.trim(), &key).unwrap(),
        status: ServerStatus::Online { latency_ms: 1 },
        last_seen: Some(Utc::now()),
        created_at: Utc::now(),
    })
    .unwrap();
    db.pin_agent_key(host, Some(&pin)).unwrap();
    let mut m = spec();
    m["placement"] = json!({"server_id":host,"agent_key":pin});
    m["image"] = json!(env("KAIEN_TEST_IMAGE"));
    m["command"] = json!(["/bin/sh", "-c", "echo kaien-018-serving; sleep 240"]);
    m["timeout_secs"] = json!(90);
    let worker = WorkerSpec {
        job: serde_json::from_value(m).unwrap(),
        restart_limit: 1,
        restart_backoff_secs: 10,
    };
    let now = Utc::now();
    let w = db.create_job_worker(&worker, now).unwrap();
    let enabled = db
        .set_job_worker_enabled(w.id, w.generation, true, now)
        .unwrap()
        .unwrap();
    let id = db.tick_job_workers(now).unwrap().start[0];
    let start = format!("/api/jobs/{id}/start");
    let (status, result) = request(&h, "POST", &start, json!({"confirm":true}), true).await;
    assert_eq!(status, StatusCode::OK);
    let lost: JobRun = serde_json::from_slice(&result).unwrap();
    assert_eq!(lost.status, JobStatus::Unknown);
    assert_eq!(
        request(&h, "POST", &start, json!({"confirm":true}), true)
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert!(db.tick_job_workers(Utc::now()).unwrap().start.is_empty());
    let mut replacement = worker.clone();
    replacement.job.command = vec!["/bin/false".into()];
    let updated = db
        .update_job_worker(w.id, enabled.generation, &replacement, Utc::now())
        .unwrap()
        .unwrap();
    let rolled = db
        .rollback_job_worker(w.id, updated.generation, Utc::now())
        .unwrap()
        .unwrap();
    assert_eq!(rolled.spec, worker);
    let actions = db.tick_job_workers(Utc::now()).unwrap();
    assert!(actions.start.is_empty());
    assert_eq!(actions.stop, vec![id]);
    assert!(path.join("accepted").exists());
    println!("Start acknowledgement dropped after real agent acceptance. Waiting for operator reconnection.");
    std::fs::write(path.join("waiting"), id.to_string()).unwrap();
    for _ in 0..180 {
        if path.join("reconnect").exists() {
            break;
        }
        kaien_orchestrator::remote_jobs::reconcile(db, &key)
            .await
            .unwrap();
        assert_eq!(
            db.get_job_run(id).unwrap().unwrap().status,
            JobStatus::Unknown
        );
        assert!(db.tick_job_workers(Utc::now()).unwrap().start.is_empty());
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    assert!(path.join("reconnect").exists());
    for _ in 0..30 {
        kaien_orchestrator::remote_jobs::reconcile(db, &key)
            .await
            .unwrap();
        let run = db.get_job_run(id).unwrap().unwrap();
        if run.status == JobStatus::Running && run.logs.contains("kaien-018-serving") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    let run = db.get_job_run(id).unwrap().unwrap();
    assert_eq!(run.status, JobStatus::Running);
    assert!(run.container_id.is_none() && run.last_observed_at.is_some());
    assert!(run.logs.contains("kaien-018-serving"));
    println!("Pinned host confirmed original running worker and signed logs");
    assert!(db.request_job_stop(id).unwrap());
    for _ in 0..40 {
        kaien_orchestrator::remote_jobs::reconcile(db, &key)
            .await
            .unwrap();
        if db.get_job_run(id).unwrap().unwrap().status == JobStatus::Cancelled {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    assert_eq!(
        db.get_job_run(id).unwrap().unwrap().status,
        JobStatus::Cancelled
    );
    let receipt = db
        .get_job_run(id)
        .unwrap()
        .unwrap()
        .last_observation
        .unwrap();
    let original = receipt.observation.request.worker.as_ref().unwrap();
    assert_eq!(original.generation, enabled.generation);
    assert!(db.tick_job_workers(Utc::now()).unwrap().start.is_empty());
    let restored = db.tick_job_workers(Utc::now()).unwrap().start;
    assert_eq!(restored.len(), 1);
    let next = db.get_job_run(restored[0]).unwrap().unwrap();
    assert_eq!(next.status, JobStatus::Planned);
    assert_eq!(next.spec, worker.job);
    assert_ne!(next.id, id);
    println!("Signed stop released the reviewed rollback plan on the original host");
}
