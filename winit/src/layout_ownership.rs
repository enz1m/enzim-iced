// Modified by enzUI contributors. See FORK.md.
use crate::core::renderer::docked::Tenure;

pub(crate) fn eligible(recording: &crate::core::renderer::Recording, required: bool) -> bool {
    !required || recording.presentation().is_some()
}

pub(crate) fn record<C, R>(
    owned: bool,
    context: &mut C,
    quiesce: impl FnOnce(&mut C),
    draw: impl FnOnce(&mut C) -> R,
) -> R {
    if owned {
        quiesce(context);
    }
    draw(context)
}

pub(crate) fn record_replacement<C, R, E>(
    owned: bool,
    running: bool,
    context: &mut C,
    stage: impl FnOnce(&mut C) -> Result<R, E>,
    quiesce: impl FnOnce(&mut C),
    draw: impl FnOnce(&mut C) -> R,
) -> R {
    if owned
        && running
        && let Ok(recording) = stage(context)
    {
        return recording;
    }
    record(owned, context, quiesce, draw)
}

pub(crate) fn prepare_ui_frame<C>(
    context: &mut C,
    reclaim: impl FnOnce(&mut C) -> bool,
    recording: impl FnOnce(&C) -> Option<crate::core::renderer::Recording>,
    retire: impl FnOnce(&mut C),
) -> bool {
    if !reclaim(context) {
        return false;
    }
    if recording(context).as_ref().is_some_and(|recording| {
        recording
            .docked_tenure()
            .is_some_and(|tenure| !tenure.activate())
    }) {
        retire(context);
    }
    true
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PresentationOwner {
    Ui,
    Lane,
}

pub(crate) fn present_or_handover<C, E>(
    recording: Option<&crate::core::renderer::Recording>,
    handover: bool,
    context: &mut C,
    mut start: impl FnMut(&mut C) -> bool,
    present: impl FnOnce(&mut C) -> Result<(), E>,
) -> Result<PresentationOwner, E> {
    let early = handover
        && recording.is_some_and(|recording| {
            recording.presentation().is_some()
                && recording.docked_tenure().is_some_and(Tenure::is_current)
        });
    if early && start(context) {
        return Ok(PresentationOwner::Lane);
    }
    present(context)?;
    if handover && !early {
        let _ = start(context);
    }
    Ok(PresentationOwner::Ui)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Admission {
    Animate,
    HandOver,
    Refuse,
}

pub(crate) struct Committed<'a> {
    pub scene: Option<&'a crate::core::renderer::Recording>,
    pub lane_available: bool,
    pub lane_running: bool,
    pub shown_by_ui: bool,
}

pub(crate) fn admission(
    requires_layout_ownership: bool,
    animations: &[crate::core::renderer::TrackAnimation],
    committed: Committed<'_>,
    now: crate::core::time::Instant,
) -> Admission {
    let Some(scene) = committed.scene else {
        return Admission::Refuse;
    };
    if !eligible(scene, requires_layout_ownership)
        || !animations
            .iter()
            .any(|animation| animation.is_usable() && !animation.is_finished(now))
    {
        return Admission::Refuse;
    }
    if committed.lane_running {
        return Admission::Animate;
    }
    // Transform-only motion requires a scene the UI has presented.
    let owned =
        scene.presentation().is_some() && scene.docked_tenure().is_some_and(Tenure::is_current);
    if committed.lane_available && (owned || committed.shown_by_ui) {
        Admission::HandOver
    } else {
        Admission::Refuse
    }
}

pub(crate) fn frame_program(
    running: bool,
    recording: Option<&crate::core::renderer::Recording>,
) -> Option<std::sync::Arc<crate::core::renderer::presentation::Program>> {
    let recording = recording
        .filter(|recording| running && recording.docked_tenure().is_some_and(Tenure::is_current))?;
    recording.presentation().cloned()
}

pub(crate) fn owned_frame_request(
    deadline: Option<crate::core::time::Instant>,
) -> crate::core::window::RedrawRequest {
    deadline.map_or(
        crate::core::window::RedrawRequest::Wait,
        crate::core::window::RedrawRequest::At,
    )
}

pub(crate) fn finish_frame<C, E>(
    context: &mut C,
    requested: Option<crate::core::window::RedrawRequest>,
    deadline: Option<crate::core::time::Instant>,
    present: impl FnOnce(&mut C) -> Result<PresentationOwner, E>,
    schedule: impl FnOnce(&mut C, crate::core::window::RedrawRequest),
) -> Result<PresentationOwner, E> {
    let result = present(context);
    if let Some(requested) = requested {
        let request = if matches!(&result, Ok(PresentationOwner::Lane)) {
            owned_frame_request(deadline)
        } else {
            requested
        };
        schedule(context, request);
    }
    result
}

pub(crate) fn preparation_delay(
    recording: &crate::core::renderer::Recording,
    animations: &[crate::core::renderer::TrackAnimation],
    active: &[crate::graphics::presentation::TrackGeneration],
    restart_allowed: bool,
    now: crate::core::time::Instant,
) -> Option<crate::core::time::Duration> {
    if !restart_allowed
        || recording.presentation().is_none()
        || !recording.docked_tenure().is_some_and(Tenure::is_current)
        || animations.is_empty()
        || animations.len() > 8
        || animations.iter().any(|animation| {
            !animation.is_usable()
                || animation.start != animations[0].start
                || active.iter().any(|current| {
                    current.node == animation.node && current.generation == animation.generation
                })
        })
    {
        return None;
    }
    now.checked_duration_since(animations[0].start)
        .filter(|delay| !delay.is_zero())
}

#[cfg(test)]
mod tests {
    use super::eligible;
    use crate::core::{
        Shell,
        renderer::{NodeId, Recording, Track},
        shell::Waker,
        window::Headless,
    };

    struct Publisher {
        overlay: bool,
    }
    struct OverlayPublisher;

    impl crate::core::Widget<(), (), ()> for Publisher {
        fn size(&self) -> crate::core::Size<crate::core::Length> {
            crate::core::Size::new(crate::core::Length::Fill, crate::core::Length::Fill)
        }
        fn layout(
            &mut self,
            tree: &mut crate::core::widget::Tree,
            _: &(),
            limits: &crate::core::layout::Limits,
        ) {
            crate::core::layout::Node::new(limits.max()).apply(tree);
        }
        fn draw(
            &self,
            _: &crate::core::widget::Tree,
            _: &mut (),
            _: &(),
            _: &crate::core::renderer::Style,
            _: crate::core::Layout,
            _: crate::core::mouse::Cursor,
            _: &crate::core::Rectangle,
        ) {
        }
        fn update(
            &mut self,
            _: &mut crate::core::widget::Tree,
            _: &crate::core::Event,
            _: crate::core::Layout,
            _: crate::core::mouse::Cursor,
            _: &(),
            shell: &mut Shell<'_, ()>,
            _: &crate::core::Rectangle,
        ) {
            if !self.overlay {
                shell.publish_docked_tracks([Track::identity(NodeId(9))]);
            }
        }
        fn overlay<'a>(
            &'a mut self,
            _: &'a mut crate::core::widget::Tree,
            _: crate::core::Layout,
            _: &(),
            _: &crate::core::Rectangle,
            _: crate::core::Vector,
            _: crate::core::Size,
        ) -> Vec<crate::core::overlay::Element<'a, (), (), ()>> {
            self.overlay
                .then(|| crate::core::overlay::Element::new(Box::new(OverlayPublisher)))
                .into_iter()
                .collect()
        }
    }
    impl crate::core::Overlay<(), (), ()> for OverlayPublisher {
        fn draw(
            &self,
            _: &mut (),
            _: &(),
            _: &crate::core::renderer::Style,
            _: crate::core::mouse::Cursor,
        ) {
        }
        fn update(
            &mut self,
            _: &crate::core::Event,
            _: crate::core::mouse::Cursor,
            _: &(),
            shell: &mut Shell<'_, ()>,
        ) {
            shell.publish_docked_tracks([Track::identity(NodeId(9))]);
        }
    }
    fn dispatched(overlay: bool) {
        use crate::runtime::user_interface::{Cache, State, UserInterface};
        let mut renderer = ();
        let mut ui = UserInterface::build(
            crate::core::Element::new(Publisher { overlay }),
            crate::core::Size::new(100.0, 100.0),
            Cache::new(),
            &mut renderer,
        );
        let (state, statuses) = ui.update(
            &Headless,
            &Waker::noop(),
            &[crate::core::Event::Mouse(
                crate::core::mouse::Event::CursorMoved {
                    position: crate::core::Point::new(10.0, 10.0),
                },
            )],
            crate::core::mouse::Cursor::Unavailable,
            &mut renderer,
            &mut crate::core::shell::Bus::new(),
        );
        assert_eq!(statuses.len(), 1);
        let State::Updated {
            requires_layout_ownership,
            tracks,
            ..
        } = state
        else {
            panic!("fixture changed its structure")
        };
        assert!(requires_layout_ownership);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].node, NodeId(9));
    }
    struct Toggle {
        repaints: bool,
    }

    impl crate::core::Widget<(), (), ()> for Toggle {
        fn size(&self) -> crate::core::Size<crate::core::Length> {
            crate::core::Size::new(crate::core::Length::Fill, crate::core::Length::Fill)
        }
        fn layout(
            &mut self,
            tree: &mut crate::core::widget::Tree,
            _: &(),
            limits: &crate::core::layout::Limits,
        ) {
            crate::core::layout::Node::new(limits.max()).apply(tree);
        }
        fn draw(
            &self,
            _: &crate::core::widget::Tree,
            _: &mut (),
            _: &(),
            _: &crate::core::renderer::Style,
            _: crate::core::Layout,
            _: crate::core::mouse::Cursor,
            _: &crate::core::Rectangle,
        ) {
        }
        fn update(
            &mut self,
            _: &mut crate::core::widget::Tree,
            event: &crate::core::Event,
            _: crate::core::Layout,
            _: crate::core::mouse::Cursor,
            _: &(),
            shell: &mut Shell<'_, ()>,
            _: &crate::core::Rectangle,
        ) {
            if !matches!(
                event,
                crate::core::Event::Mouse(crate::core::mouse::Event::ButtonPressed(_))
            ) {
                return;
            }
            let animation = proposed_animation(1);
            shell.publish(());
            shell.publish_track(animation.keyframes[0].1);
            shell.publish_track_animation(animation);
            if self.repaints {
                shell.request_redraw();
            } else {
                shell.request_track_frame();
            }
        }
    }

    fn pressed(repaints: bool, drawn: bool) -> crate::runtime::user_interface::State {
        use crate::runtime::user_interface::{Cache, UserInterface};
        let mut renderer = ();
        let mut ui = UserInterface::build(
            crate::core::Element::new(Toggle { repaints }),
            crate::core::Size::new(100.0, 100.0),
            Cache::new(),
            &mut renderer,
        );
        if drawn {
            ui.draw(
                &mut renderer,
                &(),
                &crate::core::renderer::Style::default(),
                crate::core::mouse::Cursor::Unavailable,
            );
        }
        let mut messages = crate::core::shell::Bus::new();
        let (state, _) = ui.update(
            &Headless,
            &Waker::noop(),
            &[crate::core::Event::Mouse(
                crate::core::mouse::Event::ButtonPressed(crate::core::mouse::Button::Left),
            )],
            crate::core::mouse::Cursor::Unavailable,
            &mut renderer,
            &mut messages,
        );
        assert_eq!(messages.len(), 1);
        state
    }

    fn committed_motion(state: &crate::runtime::user_interface::State) -> (bool, bool) {
        let crate::runtime::user_interface::State::Updated {
            animates_committed_scene,
            is_animation_only,
            ..
        } = state
        else {
            panic!("fixture changed its structure")
        };
        (*animates_committed_scene, *is_animation_only)
    }

    fn admit(
        scene: Option<&Recording>,
        requires_layout_ownership: bool,
        lane_running: bool,
        shown_by_ui: bool,
    ) -> super::Admission {
        super::admission(
            requires_layout_ownership,
            &[proposed_animation(1)],
            super::Committed {
                scene,
                lane_available: true,
                lane_running,
                shown_by_ui,
            },
            std::time::Instant::now(),
        )
    }

    fn handover_recording() -> Recording {
        let recorder = crate::core::renderer::docked::Recorder::default();
        recorder.observe_layout();
        Recording::new(())
            .with_presentation(driver_program(&[1]))
            .with_docked_tenure(recorder.tenure())
    }

    #[test]
    fn layout_ownership_handoff_requires_both_program_and_current_tenure() {
        use crate::core::{
            Length, Padding, Size,
            layout::{Limits, Node},
        };
        let recorder = crate::core::renderer::docked::Recorder::default();
        recorder.observe_layout();
        let recording = Recording::new(())
            .with_presentation(driver_program(&[1]))
            .with_docked_tenure(recorder.tenure());
        let _ = Node::new(Size::new(1.0, 1.0)).with_clip_presentation(
            Limits::new(Size::ZERO, Size::new(1.0, 1.0)),
            Size::new(Length::Fill, Length::Fill),
            Padding::ZERO,
        );
        recorder.observe_layout();
        assert!(!recording.docked_tenure().unwrap().is_current());
        for (case, candidate) in [
            ("transform only", Recording::new(())),
            (
                "no tenure",
                Recording::new(()).with_presentation(driver_program(&[1])),
            ),
            (
                "no program",
                Recording::new(()).with_docked_tenure(recorder.tenure()),
            ),
            ("expired tenure", recording),
        ] {
            let mut calls = Vec::new();
            let owner = super::present_or_handover(
                Some(&candidate),
                true,
                &mut calls,
                |calls| {
                    calls.push("lane");
                    true
                },
                |calls| {
                    calls.push("ui");
                    Ok::<_, ()>(())
                },
            )
            .unwrap();
            assert_eq!(owner, super::PresentationOwner::Ui, "{case}");
            assert_eq!(calls, ["ui", "lane"], "{case}");
        }
    }

    #[test]
    fn clock_rebase_overflow_refuses_without_mutation() {
        use crate::core::animation::Animation;
        use std::time::{Duration, Instant};
        let start = Instant::now();
        let mut animation = Animation::new(false).go(true, start);
        assert!(animation.shift_clock(Duration::MAX));
        let before = animation.interpolate(0.0, 1.0, start + Duration::from_secs(1));
        assert!(!animation.can_shift_clock(Duration::from_nanos(1)));
        assert!(!animation.shift_clock(Duration::from_nanos(1)));
        assert_eq!(
            animation.interpolate(0.0, 1.0, start + Duration::from_secs(1)),
            before
        );
    }

    fn driver_program(
        drivers: &[u64],
    ) -> std::sync::Arc<crate::core::renderer::presentation::Program> {
        use crate::core::{
            Length, Size,
            layout::{Limits, responsive::Rule},
            renderer::presentation::{Bounds, Expression, Layout, Node, Program, Responsive},
        };
        let mut expressions = drivers
            .iter()
            .map(|node| Expression::Driver {
                node: *node,
                channel: 0,
            })
            .collect::<Vec<_>>();
        let origin = expressions.len();
        expressions.push(Expression::Constant(0.0));
        let mut nodes = vec![Node {
            id: 100,
            layout: Layout::Fixed {
                recorded: Bounds {
                    x: 0.0,
                    y: 0.0,
                    width: 10.0,
                    height: 10.0,
                },
            },
            children: vec![],
        }];
        for (expression, driver) in drivers.iter().enumerate().rev() {
            let child = nodes.len() - 1;
            nodes.push(Node {
                id: 100 + u64::try_from(nodes.len()).unwrap(),
                layout: Layout::Responsive(std::sync::Arc::new(Responsive {
                    limits: Limits::new(Size::ZERO, Size::new(100.0, 100.0)),
                    rule: Rule::Reserve {
                        resting: 100.0,
                        progress: 0.5,
                        align_end: false,
                    },
                    child: Size::new(Length::Shrink, Length::Shrink),
                    driver: Some(*driver),
                    progress: Some(expression),
                })),
                children: vec![child],
            });
        }
        std::sync::Arc::new(
            Program::new(
                expressions,
                nodes,
                vec![],
                [origin, origin],
                Bounds {
                    x: 0.0,
                    y: 0.0,
                    width: 100.0,
                    height: 100.0,
                },
            )
            .unwrap(),
        )
    }
    fn proposed_animation(node: u64) -> crate::core::renderer::TrackAnimation {
        crate::core::renderer::TrackAnimation {
            node: NodeId(node),
            generation: 9,
            start: std::time::Instant::now(),
            duration: std::time::Duration::from_millis(180),
            keyframes: vec![
                (
                    0.0,
                    Track {
                        translation: crate::core::Vector::new(0.5, 0.0),
                        ..Track::identity(NodeId(node))
                    },
                ),
                (1.0, Track::identity(NodeId(node))),
            ],
        }
    }
    fn proposed_capture() -> crate::core::renderer::docked::Capture {
        crate::core::renderer::docked::Capture {
            layout: Err(crate::core::renderer::presentation::Error::DockedOwnershipRequired),
            animation: proposed_animation(1),
            additional: vec![],
            stationary: vec![],
            bounds: crate::core::Rectangle {
                x: 0.0,
                y: 0.0,
                width: 100.0,
                height: 100.0,
            },
        }
    }
    #[test]
    fn docked_publication_refuses_missing_required_and_malformed_driver_sets() {
        let program = driver_program(&[1, 2]);
        assert!(
            proposed_capture()
                .bind_layout(Ok(program.clone()))
                .layout
                .is_err()
        );
        let mut raw = proposed_capture();
        raw.layout = Ok(program);
        let mut messages = crate::core::shell::Bus::<()>::new();
        let mut shell = Shell::new(&Headless, Waker::noop(), &mut messages);
        assert!(!raw.publish(&mut shell));
        assert!(shell.take_tracks().is_empty() && shell.take_animations().is_empty());
        let mut oversized = proposed_capture();
        oversized.additional = (3..11).map(proposed_animation).collect();
        assert!(
            oversized
                .bind_layout(Ok(driver_program(&[1])))
                .layout
                .is_err()
        );
    }
}
