//! Confirm and archive an older run as part of starting the reviewed conversion.
use super::*;

impl App {
    pub(super) fn can_archive_run(&self) -> bool {
        self.page.starts_run()
            && self.can_start()
            && self.pending.is_some()
            && !self.fix.confirm
            && !self.country_open
            && self.reboot_confirmation.is_none()
            && self.edl_confirmation.is_none()
            && self.bootloader_prompt.is_none()
    }

    pub(super) fn start_conversion(&mut self) -> Task<Message> {
        self.refresh_pending();
        if !self.page.starts_run() || !self.can_start() {
            self.error = self.start_blocker().map(str::to_owned);
            return Task::none();
        }
        if let Some(pending) = &self.pending {
            self.archive_confirmation = Some(pending.state.clone());
            return Task::none();
        }
        if self.needs_partition_review() {
            self.advanced.review = true;
            self.agreed = false;
            self.error = None;
            return Task::none();
        }
        self.begin_start_probe()
    }

    fn begin_start_probe(&mut self) -> Task<Message> {
        self.error = None;
        if self.demo {
            return self.update(Message::StartVerified);
        }
        self.deferred = Some(Message::StartVerified);
        self.poll_device();
        Task::none()
    }

    pub(super) fn start_verified(&mut self) {
        // A second instance may have left a run while the device was probed.
        self.refresh_pending();
        if !self.page.starts_run() || !self.can_start() {
            self.error = self.start_blocker().map(str::to_owned);
        } else if let Some(pending) = &self.pending {
            self.archive_confirmation = Some(pending.state.clone());
        } else if self.page.partitions() {
            self.start_partitions();
        } else if self.page == Page::Dump {
            self.launch(
                worker::Action::Dump {
                    device: self.device.supported(),
                    loader: self.loader.clone().expect("validated loader"),
                    output: self.output.clone(),
                    dump_root: self
                        .preferences
                        .dump_root
                        .clone()
                        .expect("validated dump location"),
                },
                RunKind::Dump,
            );
        } else if self.page == Page::Simple {
            self.launch(
                worker::Action::Simple {
                    folder: self.simple.clone().expect("located package").0.image_dir,
                },
                RunKind::Simple,
            );
        } else if self.page == Page::Edit {
            self.launch(
                worker::Action::Edit {
                    device: self.device.supported(),
                    loader: self.loader.clone().expect("validated loader"),
                    output: self.output.clone(),
                    bootloader: None,
                },
                RunKind::Edit,
            );
        } else if self.page == Page::Bootloader {
            self.launch(
                worker::Action::Edit {
                    device: self.device.supported(),
                    loader: self.loader.clone().expect("validated loader"),
                    output: self.output.clone(),
                    bootloader: Some(self.bootloader.expect("chosen bootloader action")),
                },
                RunKind::Bootloader,
            );
        } else {
            self.launch(
                worker::Action::Full {
                    approved: Box::new(self.report.clone().expect("validated firmware")),
                    rollback_mode: self.rollback_mode,
                    options: self.options().expect("validated options"),
                    output: self.output.clone(),
                },
                RunKind::Convert,
            );
        }
    }

    pub(super) fn confirm_archive_run(&mut self) -> Task<Message> {
        if !self.can_archive_run() {
            return Task::none();
        }
        let Some(expected) = self.archive_confirmation.take() else {
            return Task::none();
        };
        self.activity = Some(Activity::Archive);
        self.error = None;
        if self.demo {
            return Task::done(Message::RunArchived(Ok("Demo/history/archived-run".into())));
        }
        let path = self.state_path.clone();
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    StateStore::new(path).archive_for_new_run(&expected)
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
            },
            Message::RunArchived,
        )
    }

    pub(super) fn run_archived(&mut self, result: Result<PathBuf, String>) -> Task<Message> {
        if self.activity != Some(Activity::Archive) {
            return Task::none();
        }
        self.activity = None;
        match result {
            Ok(_) => {
                self.pending = None;
                self.refresh_pending();
                if self.startup_error.is_none() && self.pending.is_none() {
                    // Keep the reviewed NEW settings and consent. Reprobe before
                    // launch; neither the old run's settings nor slot is reused.
                    return self.begin_start_probe();
                }
                self.error = Some(self.tr("archive_another_run_appeared_or_its_record").into());
            }
            Err(error) => {
                self.refresh_pending();
                self.error = Some(error);
            }
        }
        Task::none()
    }
}

pub(super) fn modal(app: &App) -> iced::widget::Container<'_, Message> {
    use super::view::*;
    use iced::Fill;
    use iced::widget::{column, row, space};
    panel(
        column![
            label(app.tr("archive_archive_run_and_start_over")).size(24),
            label(app.tr("archive_stop_the_previous_run_and_prepare")),
            row![
                space().width(Fill),
                action(
                    app.tr("archive_cancel"),
                    Message::CancelArchiveRun,
                    !app.busy()
                )
                .style(soft_style),
                action(
                    app.tr("archive_confirm"),
                    Message::ConfirmArchiveRun,
                    app.can_archive_run()
                ),
            ]
            .spacing(12),
        ]
        .spacing(20),
    )
    .max_width(600)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready() -> App {
        let mut app = App::base(true);
        app.seed_preview("confirm-pending");
        app
    }

    #[test]
    fn start_with_pending_opens_confirmation_and_cancel_preserves_both_runs_settings() {
        let mut app = ready();
        let region = app.region;
        assert!(app.can_start());
        let _ = app.update(Message::ConfirmArchiveRun);
        assert_eq!(app.activity, None);
        let _ = app.update(Message::Start);
        for message in [
            Message::Tick,
            Message::Home,
            Message::StartVerified,
            Message::Convert,
        ] {
            let _ = app.update(message);
            assert!(app.archive_confirmation.is_some());
            assert_eq!(app.page, Page::Confirm);
            assert_eq!(app.activity, None);
        }
        let _ = app.update(Message::CancelArchiveRun);
        assert!(app.archive_confirmation.is_none());
        assert!(app.pending.is_some());
        assert_eq!(app.region, region);
        assert!(app.agreed && app.can_start());
    }

    #[test]
    fn pending_does_not_bypass_connection_driver_firmware_or_consent_checks() {
        let mut app = ready();
        app.device.snapshot = Default::default();
        let _ = app.update(Message::Start);
        assert!(!app.can_start() && app.archive_confirmation.is_none());
        for activity in [
            Activity::Inspect,
            Activity::Dialog,
            Activity::Install,
            Activity::Archive,
            Activity::Run,
        ] {
            let mut app = ready();
            app.activity = Some(activity);
            let _ = app.update(Message::Start);
            assert!(!app.can_start() && app.archive_confirmation.is_none());
        }
        let mut app = ready();
        app.agreed = false;
        assert!(!app.can_start());
        app.agreed = true;
        app.report = None;
        assert!(!app.can_start());
        app.seed_preview("confirm-pending");
        app.startup_error = Some("state error".into());
        assert!(!app.can_start());
    }

    #[test]
    fn archive_success_starts_the_reviewed_new_conversion_without_resetting_options() {
        let mut app = ready();
        app.country = Some("US".into());
        app.rollback_mode = lapiswitch_core::deviceinfo::RollbackMode::Keep;
        let folder = app.folder.clone();
        let _ = app.update(Message::Start);
        let _ = app.update(Message::ConfirmArchiveRun);
        assert_eq!(app.activity, Some(Activity::Archive));
        assert!(app.pending.is_some());
        let _ = app.update(Message::RunArchived(Ok("history/record".into())));
        assert!(app.pending.is_none());
        assert_eq!(app.activity, Some(Activity::Run));
        assert_eq!(app.page, Page::Progress);
        assert_eq!(app.folder, folder);
        assert_eq!(app.country.as_deref(), Some("US"));
        assert_eq!(
            app.rollback_mode,
            lapiswitch_core::deviceinfo::RollbackMode::Keep
        );
    }

    #[test]
    fn failed_archive_keeps_pending_and_never_starts_writes() {
        let mut app = ready();
        let _ = app.update(Message::Start);
        let _ = app.update(Message::ConfirmArchiveRun);
        let _ = app.update(Message::RunArchived(Err("history access denied".into())));
        assert_eq!(app.activity, None);
        assert_eq!(app.page, Page::Confirm);
        assert!(app.pending.is_some());
        assert!(app.error.as_deref().unwrap().contains("access denied"));
        let _ = app.update(Message::Start);
        assert!(app.archive_confirmation.is_some());
    }

    #[test]
    fn a_pending_record_seen_after_the_probe_still_needs_confirmation() {
        let mut app = ready();
        let _ = app.update(Message::StartVerified);
        assert!(app.archive_confirmation.is_some());
        assert_eq!(app.activity, None);
    }

    #[test]
    fn disconnect_after_archival_blocks_the_new_run() {
        let mut app = ready();
        let _ = app.update(Message::Start);
        let _ = app.update(Message::ConfirmArchiveRun);
        app.device.snapshot = Default::default();
        let _ = app.update(Message::RunArchived(Ok("history/record".into())));
        assert_eq!(app.activity, None);
        assert!(app.error.is_some());
    }

    fn simple() -> App {
        let mut app = App::base(true);
        app.seed_preview("simple-flash");
        app
    }

    #[test]
    fn a_simple_flash_checks_no_model_but_the_other_tasks_still_do() {
        use crate::device::Mode;
        for model in ["TB520FU", "TB522FU", "TB321FU", ""] {
            let mut app = simple();
            app.device.snapshot.model = model.into();
            for mode in [Mode::Adb, Mode::Recovery, Mode::Edl] {
                app.device.snapshot.mode = mode;
                assert!(app.can_start(), "{model} {mode:?}");
            }
            for mode in [Mode::Fastboot, Mode::Fastbootd, Mode::None] {
                app.device.snapshot.mode = mode;
                assert!(!app.can_start(), "{model} {mode:?}");
            }
        }
        for screen in ["confirm", "bootloader", "deviceinfo-edit"] {
            let mut app = App::base(true);
            app.seed_preview(screen);
            app.agreed = true;
            assert!(app.can_start(), "{screen}");
            app.device.snapshot.model = "TB321FU".into();
            assert!(!app.can_start(), "{screen}");
        }
    }

    #[test]
    fn a_simple_flash_needs_a_package_consent_and_drivers() {
        let mut app = simple();
        app.agreed = false;
        assert!(!app.can_start());
        let mut app = simple();
        app.simple = None;
        assert!(!app.can_start());
        let mut app = simple();
        app.driver_status = None;
        assert!(!app.can_start());
        // Opening the page again asks for the consent again.
        let mut app = simple();
        let _ = app.update(Message::Simple);
        assert!(!app.agreed && app.page == Page::Simple);
    }

    #[test]
    fn every_page_that_starts_a_run_can_archive_an_unfinished_one() {
        for (screen, page) in [
            ("confirm-pending", Page::Confirm),
            ("deviceinfo-edit", Page::Edit),
            ("bootloader", Page::Bootloader),
            ("dump", Page::Dump),
            ("simple-flash", Page::Simple),
            ("partition-dump", Page::PartitionDump),
            ("partition-flash", Page::PartitionFlash),
        ] {
            let mut app = App::base(true);
            app.seed_preview(screen);
            assert_eq!(app.page, page);
            app.agreed = true;
            app.pending = ready().pending;
            assert!(app.can_start(), "{screen}: {:?}", app.start_blocker());
            let _ = app.update(Message::Start);
            assert!(app.archive_confirmation.is_some(), "{screen}");
            assert!(app.can_archive_run(), "{screen}");
            let _ = app.update(Message::ConfirmArchiveRun);
            assert_eq!(app.activity, Some(Activity::Archive), "{screen}");
        }
    }

    #[test]
    fn a_simple_flash_archives_an_unfinished_run_before_it_starts() {
        let mut app = simple();
        app.pending = ready().pending;
        let _ = app.update(Message::Start);
        assert!(app.archive_confirmation.is_some());
        assert_eq!(app.activity, None);
        let _ = app.update(Message::ConfirmArchiveRun);
        let _ = app.update(Message::RunArchived(Ok("history/record".into())));
        assert_eq!(app.activity, Some(Activity::Run));
        assert_eq!(app.run_kind, RunKind::Simple);
        assert_eq!(app.progress.flow, crate::progress::Flow::Simple);
    }

    #[test]
    fn the_searched_build_number_replaces_the_fingerprint_value_of_its_package_only() {
        let mut app = simple();
        let folder = app.simple.as_ref().unwrap().0.image_dir.clone();
        let build = |app: &App| app.simple.as_ref().unwrap().1.build.clone();
        let short = build(&app);
        app.simple_search = Some(Default::default());
        app.event(Event::SimpleBuild("other".into(), Some("X".into())));
        assert!(app.simple_search.is_some() && build(&app) == short);
        // Searching never blocks the start; nothing found keeps the value.
        assert!(app.can_start());
        app.event(Event::SimpleBuild(folder.clone(), None));
        assert!(app.simple_search.is_none() && build(&app) == short);
        app.event(Event::SimpleBuild(folder, Some("FULL".into())));
        assert_eq!(build(&app).as_deref(), Some("FULL"));
        let stop: std::sync::Arc<std::sync::atomic::AtomicBool> = Default::default();
        app.simple_search = Some(stop.clone());
        let _ = app.update(Message::Start);
        assert!(stop.load(std::sync::atomic::Ordering::Relaxed));
    }
}
