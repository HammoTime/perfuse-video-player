use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum EpisodeAction {
    Previous,
    Next,
    Autoplay,
}

/// Kept with the playing episode, so closing the player discards outstanding replies.
pub(super) struct EpisodeNavigation {
    source: Source,
    current: Item,
    previous: bool,
    next: bool,
    state: Switch,
}

enum Switch {
    Idle,
    Loading {
        action: EpisodeAction,
        reply: Receiver<media::SourceResult<Option<Item>>>,
    },
    Stopping(Box<Item>, usize),
}

impl EpisodeNavigation {
    pub(super) fn new(source: Source, current: Item) -> Self {
        Self {
            source,
            current,
            previous: true,
            next: true,
            state: Switch::Idle,
        }
    }

    pub(super) fn available(&self, action: EpisodeAction) -> bool {
        matches!(self.state, Switch::Idle)
            && match action {
                EpisodeAction::Previous => self.previous,
                EpisodeAction::Next | EpisodeAction::Autoplay => self.next,
            }
    }

    pub(super) fn loading(&self) -> bool {
        matches!(self.state, Switch::Loading { .. })
    }

    pub(super) fn request(&mut self, ctx: &egui::Context, action: EpisodeAction) {
        if !self.available(action) {
            return;
        }
        let (tx, reply) = mpsc::channel();
        self.state = Switch::Loading { action, reply };
        let (source, current, ctx) = (self.source.clone(), self.current.clone(), ctx.clone());
        tasks::spawn(move || {
            let forward = action != EpisodeAction::Previous;
            let result =
                media::adjacent_episode(source.as_ref(), &current, forward).and_then(|id| {
                    let Some(id) = id else {
                        return Ok(None);
                    };
                    let item = source.item(&id)?;
                    if item.kind != Kind::Episode || item.id != id || item.id == current.id {
                        return Err("The server returned an unexpected episode.".into());
                    }
                    Ok(Some(item))
                });
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    pub(super) fn poll(
        &mut self,
        player: &player::Player,
        resolution: prefs::Resolution,
    ) -> Option<String> {
        let Switch::Loading { action, reply } = &self.state else {
            return None;
        };
        let action = *action;
        let result = match reply.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => Err("Could not load the episode.".into()),
        };
        self.state = Switch::Idle;
        match result {
            Ok(Some(item)) => {
                let preferred = resolution.select(&item.versions);
                let playable = |v: &media::Version| matches!(v.stream, Stream::Direct(_));
                let version = if item.versions.get(preferred).is_some_and(playable) {
                    preferred
                } else if let Some(index) = item.versions.iter().position(playable) {
                    index
                } else {
                    return Some("The selected episode has no playable version.".into());
                };
                self.state = Switch::Stopping(Box::new(item), version);
                if action != EpisodeAction::Autoplay {
                    player.stop();
                }
                None
            }
            Ok(None) if action != EpisodeAction::Previous => {
                self.next = false;
                (action == EpisodeAction::Next).then(|| "There is no next episode.".into())
            }
            Ok(None) => {
                self.previous = false;
                Some("There is no previous episode.".into())
            }
            Err(error) => Some(error.into()),
        }
    }

    pub(super) fn into_target(self) -> Option<(Source, Item, usize)> {
        match self.state {
            Switch::Stopping(item, version) => Some((self.source, *item, version)),
            _ => None,
        }
    }
}
