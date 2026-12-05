use super::*;

#[test]
fn hovering_next_chapter_sends_nothing_and_one_click_sends_one_command() {
    for fullscreen in [false, true] {
        let mut harness = playback([860.0, 620.0]);
        let (player, commands) = player::Player::test_with_commands();
        harness.state_mut().playback.player = Some(player);
        harness.state_mut().playback.fullscreen = fullscreen;
        harness.run_steps(3);

        let next = harness.get_by_label("Next chapter").rect().center();
        harness.hover_at(next);
        harness.run_steps(60); // Allow the tooltip to appear while the pointer rests.
        assert_eq!(commands.try_recv(), Err(mpsc::TryRecvError::Empty));
        harness.drag_at(next);
        harness.run_steps(3);
        assert_eq!(commands.try_recv(), Err(mpsc::TryRecvError::Empty));
        harness.drop_at(next);
        harness.run_steps(10);
        assert_eq!(
            commands.try_iter().collect::<Vec<_>>(),
            [player::Control::Chapter(1)]
        );
    }
}
