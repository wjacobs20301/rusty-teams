use super::*;

#[derive(Clone)]
pub(super) struct RemoteCall {
    pub(super) signaling: Arc<Signaling>,
    pub(super) conversation: Conversation,
    pub(super) participant: Participant,
    pub(super) threadless: bool,
}

#[derive(Default)]
pub(super) struct Live {
    pub(super) peers: Vec<PeerConnection>,
    pub(super) audio: Option<AudioSetup>,
    pub(super) remote: Option<RemoteCall>,
    pub(super) broker: Option<JoinHandle<()>>,
    pub(super) broker_running: Arc<AtomicBool>,
    pub(super) callbacks: Option<mpsc::UnboundedReceiver<TrouterCallback>>,
    pub(super) route_id: Option<String>,
    pub(super) call_legs: Vec<String>,
    pub(super) skip_leave: bool,
    pub(super) cancel_leave: bool,
    pub(super) video_tasks: Vec<JoinHandle<()>>,
    pub(super) record_tasks: Vec<JoinHandle<()>>,
    pub(super) video_counters: Arc<VideoCounters>,
}

pub(super) async fn stop_local_publish(
    local_video: &mut LocalVideo,
    remote: &RemoteCall,
    media_links: &BTreeMap<String, String>,
    requests: &mut DescriptionRequests,
    control: &CallControl,
    timeline: &Timeline,
) {
    let camera_mid = local_video.camera_mid();
    let share_mid = local_video.share_mid();
    let was_sharing = local_video.sharing();
    let was_camera = local_video.camera_on() || local_video.camera_previewing();
    if was_sharing {
        local_video.stop_share();
        clear_share(control);
    }
    if was_camera {
        local_video.stop_camera();
        control.send(CallUpdate::Camera(false));
    }
    local_video.clear_lines();
    let Some(url) = media_links.get("updateMediaDescriptions").cloned() else {
        return;
    };
    let mut descriptions = Vec::new();
    if was_camera {
        descriptions.push(MediaDescription::camera_line(
            camera_mid.unwrap_or_else(|| CAMERA_MID.to_owned()),
            false,
        ));
    }
    if was_sharing {
        descriptions.push(MediaDescription::share_line(
            share_mid.unwrap_or_else(|| SHARE_MID.to_owned()),
            false,
        ));
    }
    if descriptions.is_empty() {
        return;
    }
    requests.reset_leg();
    let id = requests.next_id();
    match remote
        .signaling
        .update_media_descriptions(&url, &descriptions, id)
        .await
    {
        Ok(DescriptionsAnswer::Accepted) => timeline.record(
            "updateMediaDescriptions",
            format!("publish off before leave, request {id}"),
        ),
        Ok(DescriptionsAnswer::EscalationInProgress) => timeline.record(
            "updateMediaDescriptions failed",
            format!("publish off before leave, request {id}: 491 escalation in progress"),
        ),
        Err(error) => timeline.record(
            "updateMediaDescriptions failed",
            format!("publish off before leave: {error}"),
        ),
    }
}

// A broken route must not keep peers, video tasks and the callback route
// alive for a full HTTP timeout per leg. Leave first, then end independent
// legs together so even the last one gets a chance to reach the service.
const CLEANUP_REQUEST_LIMIT: Duration = Duration::from_secs(4);

async fn finish_signaling(
    leave: impl std::future::Future<Output = Result<()>>,
    legs: impl IntoIterator<Item = impl std::future::Future<Output = Result<()>>>,
    limit: Duration,
    timeline: &Timeline,
) -> bool {
    let clean = match timeout(limit, leave).await {
        Ok(Ok(())) => true,
        Ok(Err(error)) => {
            timeline.record("leave failed", error.to_string());
            false
        }
        Err(_) => {
            timeline.record("leave failed", "request timed out");
            false
        }
    };
    let results =
        futures_util::future::join_all(legs.into_iter().map(|leg| timeout(limit, leg))).await;
    for result in results {
        match result {
            Ok(Ok(())) => {}
            Ok(Err(error)) => timeline.record("callLeg end failed", error.to_string()),
            Err(_) => timeline.record("callLeg end failed", "request timed out"),
        }
    }
    clean
}

pub(super) async fn tear_down(
    mut live: Live,
    inner: &Inner,
    timeline: &Timeline,
    report: &mut CallReport,
    cancelled: bool,
) {
    if crate::noise_stage::overloaded() {
        timeline.record("noise suppression", "DeepFilterNet too slow, WebRTC only");
    }
    // Stop keep-alive / broker first so Teams does not see us as still present.
    live.broker_running.store(false, Ordering::SeqCst);
    if let Some(broker) = live.broker.take() {
        broker.abort();
    }
    if let Some(audio) = live.audio.take() {
        audio.stop().await;
    }
    // Leave and drop call legs while peers are still open, then close media.
    if !live.skip_leave
        && let Some(remote) = &live.remote
    {
        let reason = if cancelled {
            LeaveReason::Cancel
        } else {
            LeaveReason::Hangup
        };
        report.left_cleanly = finish_signaling(
            remote
                .signaling
                .leave(&remote.conversation, &remote.participant, reason),
            live.call_legs
                .iter()
                .map(|leg| remote.signaling.end_call_leg(leg)),
            CLEANUP_REQUEST_LIMIT,
            timeline,
        )
        .await;
    }
    if report.end.is_none()
        && let Some(callbacks) = live.callbacks.as_mut()
        && live.remote.is_some()
    {
        let waited = timeout(END_CALLBACK_WAIT, async {
            while let Some(callback) = callbacks.recv().await {
                let event = handle_callback(&callback, timeline);
                if let Ok(CallEvent::End(end)) = event {
                    return Some(end);
                }
            }
            None
        })
        .await;
        report.end = waited.ok().flatten();
    }
    for peer in &live.peers {
        peer.close();
    }
    for task in live.video_tasks.drain(..) {
        task.abort();
    }
    for task in live.record_tasks.drain(..) {
        task.abort();
    }
    if let Some(route_id) = &live.route_id {
        inner.unregister_route(route_id);
    }
    timeline.record("closed", "peer closed, call route removed");
}

pub(super) fn setup_end_kind(end: &CallEnd) -> EndKind {
    match end.kind() {
        EndKind::Normal | EndKind::Other => EndKind::Unavailable,
        kind => kind,
    }
}

pub(super) fn handle_callback(
    callback: &TrouterCallback,
    timeline: &Timeline,
) -> Result<CallEvent> {
    let body = decode_body(callback)?;
    let (_, event) = classify(&callback.path, body)?;
    let detail = match &event {
        CallEvent::Acceptance(acceptance) => format!(
            "answer sdp {} bytes, fromMixer={}",
            acceptance.sdp.len(),
            acceptance.from_mixer
        ),
        CallEvent::End(end) => format!(
            "code={} subCode={} phrase={}",
            end.code, end.sub_code, end.phrase
        ),
        CallEvent::Progress(status) => format!("{status:?}"),
        CallEvent::ConversationEnd(body)
        | CallEvent::Rejection(body)
        | CallEvent::AddParticipantFailure(body)
        | CallEvent::AdmitFailure(body)
        | CallEvent::RetargetCompletion(body) => outcome_summary(body),
        CallEvent::ControlVideoStreaming(body) => parse_request(body)
            .map_or_else(|| "body not understood".to_owned(), |request| request.shape),
        CallEvent::MediaAcknowledgement(ack) => {
            let names = ack.links.keys().cloned().collect::<Vec<_>>().join(",");
            if names.is_empty() {
                format!("links=none keys={}", ack.keys)
            } else {
                format!("links={names}")
            }
        }
        _ => String::new(),
    };
    timeline.record(format!("Trouter {}", event.name()), detail);
    match &event {
        CallEvent::Acceptance(acceptance) => timeline.record_sdp("remote answer", &acceptance.sdp),
        CallEvent::MediaAnswer(answer) => timeline.record_sdp("remote answer", &answer.sdp),
        CallEvent::MediaRenegotiation(renegotiation) => {
            timeline.record_sdp("remote offer", &renegotiation.sdp);
            let names = renegotiation
                .links
                .keys()
                .cloned()
                .collect::<Vec<_>>()
                .join(",");
            timeline.record(
                "renegotiation links",
                if names.is_empty() {
                    "none".to_owned()
                } else {
                    names
                },
            );
        }
        _ => {}
    }
    Ok(event)
}

pub(super) async fn poll_broker(
    signaling: Arc<Signaling>,
    conversation: Conversation,
    running: Arc<AtomicBool>,
) {
    let Ok(first) = conversation.link("subscribe") else {
        return;
    };
    let mut url = first.to_owned();
    while running.load(Ordering::SeqCst) {
        match signaling.poll_broker(&url).await {
            Ok(Some(next)) => url = next,
            Ok(None) => tokio::time::sleep(BROKER_IDLE_WAIT).await,
            Err(_) => tokio::time::sleep(BROKER_RETRY_WAIT).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_stalled_leave_and_leg_do_not_prevent_other_cleanup() {
        let timeline = Timeline::new(false);
        let finished = std::cell::Cell::new(false);
        let finish_flag = &finished;
        let legs = [true, false].into_iter().map(|stall| async move {
            if stall {
                return std::future::pending().await;
            }
            finish_flag.set(true);
            Ok(())
        });
        let operation = finish_signaling(
            std::future::pending(),
            legs,
            Duration::from_millis(10),
            &timeline,
        );
        assert!(!timeout(Duration::from_secs(1), operation).await.unwrap());
        assert!(finished.get());
        assert_eq!(timeline.entries().len(), 2);
    }

    #[tokio::test]
    async fn a_confirmed_leave_stays_confirmed_if_an_old_leg_times_out() {
        let timeline = Timeline::new(false);
        let clean = finish_signaling(
            async { Ok(()) },
            [std::future::pending()],
            Duration::from_millis(10),
            &timeline,
        )
        .await;
        assert!(clean);
        assert_eq!(timeline.entries().len(), 1);
    }
}
