//! LTBox's advanced tasks: image inspection, `.x` to XML conversion and the
//! partition dump and flash. The first two only work on local files.
use super::fluent::{self, Severity, glyph, icon};
use super::view::*;
use super::*;
use iced::widget::{
    self, button, checkbox, column, container, row, scrollable, space, text_editor,
};
use iced::{Alignment, Fill};
use lapiswitch_core::partitions::Change;
use lapiswitch_core::storage::Partition;

/// The files LTBox offers to write to a partition.
pub(super) const PARTITION_EXTENSIONS: &[&str] = &["img", "bin", "mbn", "melf", "elf", "efi"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Column {
    Lun,
    Name,
    Start,
    Size,
}
#[derive(Debug, Clone)]
pub(super) enum AdvancedMessage {
    Open(Page),
    PickImages,
    ImagesPicked(Option<Vec<PathBuf>>),
    /// Choose a recent image, or remove it from the list.
    RecentImage(PathBuf),
    ForgetImage(PathBuf),
    Inspect,
    /// Selecting and scrolling in the image report.
    Report(text_editor::Action),
    Convert,
    Query(String),
    SelectedOnly(bool),
    Sort(Column),
    Select(usize, bool),
    /// Select or deselect every partition the search shows.
    SelectShown(bool),
    Erase(usize),
    Clear(usize),
    /// Forget the partitions so that they can be read again.
    Rescan,
    /// A mouse button was used on a partition page: typing goes on into the
    /// search, wherever the click was.
    KeepSearch,
    /// Whether the search has the keyboard.
    SearchFocused(bool),
    /// Leave the partition list, booting the device out of EDL.
    Cancel,
    ReviewClose,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Plan {
    Write(PathBuf),
    Erase,
}
/// A partition of the device with what is chosen for it on either page.
#[derive(Debug, Clone)]
pub(super) struct Row {
    pub partition: Partition,
    pub selected: bool,
    pub plan: Option<Plan>,
}
impl Row {
    fn new(partition: Partition) -> Self {
        Self {
            partition,
            selected: false,
            plan: None,
        }
    }
    fn size(&self) -> u64 {
        self.partition.size_bytes().unwrap_or(0)
    }
}
#[derive(Default)]
pub(super) struct Advanced {
    /// The partitions read from the device, shared by both partition pages.
    pub rows: Option<Vec<Row>>,
    query: String,
    selected_only: bool,
    /// The sorted column, and whether it is descending.
    sort: Option<(Column, bool)>,
    /// The review of the partition changes is open.
    pub review: bool,
    /// The chosen images and, once inspected, their report.
    images: Vec<PathBuf>,
    pub report: Option<text_editor::Content>,
    pub xml_source: Option<PathBuf>,
    pub xml_output: Option<PathBuf>,
    /// How many files the last conversion wrote, and where.
    xml_done: Option<(usize, PathBuf)>,
}
impl Advanced {
    fn chosen(&self, page: Page) -> Vec<&Row> {
        self.rows
            .iter()
            .flatten()
            .filter(|row| is_chosen(row, page))
            .collect()
    }
    /// The rows that the search and the filter leave, in the sorted order.
    fn shown(&self, page: Page) -> Vec<usize> {
        let Some(rows) = &self.rows else {
            return vec![];
        };
        let query = self.query.trim().to_lowercase();
        let mut shown: Vec<usize> = (0..rows.len())
            .filter(|&i| rows[i].partition.name.to_lowercase().contains(&query))
            .filter(|&i| !self.selected_only || is_chosen(&rows[i], page))
            .collect();
        if let Some((column, descending)) = self.sort {
            shown.sort_by(|&a, &b| {
                let (a, b) = (&rows[a].partition, &rows[b].partition);
                let order = match column {
                    Column::Lun => a.lun.cmp(&b.lun),
                    Column::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                    Column::Start => a.start_sector.cmp(&b.start_sector),
                    Column::Size => a.num_sectors.cmp(&b.num_sectors),
                };
                if descending { order.reverse() } else { order }
            });
        }
        shown
    }
    pub fn dump_partitions(&self) -> Vec<Partition> {
        self.chosen(Page::PartitionDump)
            .into_iter()
            .map(|row| row.partition.clone())
            .collect()
    }
    pub fn changes(&self) -> Vec<Change> {
        self.chosen(Page::PartitionFlash)
            .into_iter()
            .map(|row| Change {
                partition: row.partition.clone(),
                image: match &row.plan {
                    Some(Plan::Write(image)) => Some(image.clone()),
                    _ => None,
                },
            })
            .collect()
    }
}
fn is_chosen(row: &Row, page: Page) -> bool {
    if page == Page::PartitionFlash {
        row.plan.is_some()
    } else {
        row.selected
    }
}

/// The partition search, by the id that gives it the keyboard.
const SEARCH: &str = "partition-search";

impl App {
    /// The partitions of a device waiting in EDL are listed. The side menu is
    /// locked meanwhile, so that Cancel boots the device again.
    pub(super) fn partitions_listed(&self) -> bool {
        self.page.partitions() && self.advanced.rows.is_some()
    }
    /// The partition search can be typed into: it is shown and no dialog
    /// covers it.
    fn partition_search_open(&self) -> bool {
        self.partitions_listed()
            && self.activity.is_none()
            && !self.advanced.review
            && !self.close_warning
            && !self.fix.confirm
            && self.disclaimer.is_none()
    }
    /// The step still missing on a partition page.
    pub(super) fn partition_hint(&self) -> Option<&'static str> {
        if self.loader.is_none() {
            return Some(self.tr("app_select_the_edl_loader_file"));
        }
        if self.page == Page::PartitionDump && self.preferences.dump_root.is_none() {
            return Some(self.tr("app_choose_where_to_save_the_dump"));
        }
        self.advanced.rows.as_ref()?;
        if self.page == Page::PartitionDump {
            if self.advanced.chosen(self.page).is_empty() {
                Some(self.tr("app_choose_the_partitions_to_dump"))
            } else {
                None
            }
        } else if self.advanced.chosen(self.page).is_empty() {
            Some(self.tr("app_choose_the_partitions_to_change"))
        } else if self.advanced.review && !self.agreed {
            Some(self.tr("app_check_the_partition_changes_and"))
        } else {
            None
        }
    }
    /// The first Start of a flash opens the review of its changes.
    pub(super) fn needs_partition_review(&self) -> bool {
        self.page == Page::PartitionFlash
            && self.advanced.rows.is_some()
            && !(self.advanced.review && self.agreed)
    }
    /// Reads the partitions, or starts with those chosen.
    pub(super) fn start_partitions(&mut self) {
        let loader = self.loader.clone().expect("validated loader");
        if self.advanced.rows.is_none() {
            if self.demo {
                self.event(Event::Partitions(Ok(demo_partitions())));
                return;
            }
            self.logs.clear();
            self.activity = Some(Activity::Edl);
            worker::scan_partitions(self.tx.clone(), loader, self.state_path.clone());
        } else if self.page == Page::PartitionDump {
            self.launch(
                worker::Action::PartitionDump {
                    loader,
                    partitions: self.advanced.dump_partitions(),
                    dump_root: self
                        .preferences
                        .dump_root
                        .clone()
                        .expect("validated dump location"),
                },
                RunKind::PartitionDump,
            );
        } else if !self.needs_partition_review() {
            self.launch(
                worker::Action::PartitionFlash {
                    loader,
                    changes: self.advanced.changes(),
                },
                RunKind::PartitionFlash,
            );
        }
    }
    /// The device left EDL or its scan ended; probe it again at once.
    fn edl_activity_ended(&mut self) {
        self.activity = None;
        self.close_warning = false;
        self.transfer_line = None;
        self.device.next = std::time::Instant::now();
    }
    pub(super) fn partitions_scanned(&mut self, result: Result<Vec<Partition>, String>) {
        self.edl_activity_ended();
        match result {
            Ok(partitions) => {
                // Until the next probe, the snapshot is from before the scan.
                self.device.snapshot.mode = crate::device::Mode::Edl;
                self.advanced.rows = Some(partitions.into_iter().map(Row::new).collect());
                self.advanced.query.clear();
                self.advanced.selected_only = false;
                self.advanced.sort = None;
                self.queued.push(iced::widget::operation::focus(SEARCH));
            }
            Err(error) => self.error = Some(error),
        }
    }
    pub(super) fn left_edl(&mut self, result: Result<(), String>) {
        self.edl_activity_ended();
        match result {
            Ok(()) => {
                self.advanced.rows = None;
                self.notice = Some(self.tr("app_the_device_is_rebooting").into());
            }
            Err(error) => self.error = Some(error),
        }
    }
    pub(super) fn images_reported(&mut self, result: Result<String, String>) {
        self.activity = None;
        match result {
            Ok(report) => {
                self.advanced.report = Some(text_editor::Content::with_text(&report));
                if self.preferences.remember_images(&self.advanced.images) {
                    self.save_preferences();
                }
            }
            Err(error) => self.error = Some(error),
        }
    }
    pub(super) fn xml_converted(&mut self, result: Result<(usize, PathBuf), String>) {
        self.activity = None;
        match result {
            Ok(done) => self.advanced.xml_done = Some(done),
            Err(error) => self.error = Some(error),
        }
    }
    pub(super) fn xml_source_picked(&mut self, folder: PathBuf) {
        self.advanced.xml_output = Some(folder.join("xml"));
        self.advanced.xml_source = Some(folder);
        self.advanced.xml_done = None;
    }
    /// The file for a partition; one that cannot fit is refused at once.
    pub(super) fn partition_image_picked(&mut self, index: usize, path: PathBuf) {
        let size = match std::fs::metadata(&path) {
            Ok(file) => file.len(),
            Err(error) => {
                self.error = Some(format!("{}: {error}", path.display()));
                return;
            }
        };
        let Some(row) = self.advanced.rows.as_mut().and_then(|r| r.get_mut(index)) else {
            return;
        };
        if size == 0 || size > row.size() {
            let name = row.partition.name.clone();
            self.error = Some(format!(
                "{name}: {}",
                self.tr("app_the_file_is_empty_or_too_large")
            ));
            return;
        }
        row.plan = Some(Plan::Write(path));
    }
    pub(super) fn images_picked(&mut self, paths: Option<Vec<PathBuf>>) {
        self.activity = None;
        if let Some(paths) = paths {
            self.error = None;
            self.advanced.report = None;
            self.advanced.images = paths;
        }
    }
    pub(super) fn advanced_update(&mut self, message: AdvancedMessage) -> Task<Message> {
        match message {
            AdvancedMessage::Open(page) => {
                self.page = page;
                self.agreed = false;
                self.error = None;
                if page == Page::ImageInfo {
                    self.advanced.images.clear();
                    self.advanced.report = None;
                }
                if self.partition_search_open() {
                    return iced::widget::operation::focus(SEARCH);
                }
            }
            AdvancedMessage::KeepSearch => {
                if self.partition_search_open() {
                    // Focusing moves the cursor to the end, so a click into
                    // the search itself is left alone.
                    return iced::widget::operation::is_focused(SEARCH)
                        .map(|focused| send(AdvancedMessage::SearchFocused(focused)));
                }
            }
            AdvancedMessage::SearchFocused(focused) => {
                if !focused && self.partition_search_open() {
                    return iced::widget::operation::focus(SEARCH);
                }
            }
            AdvancedMessage::PickImages if self.demo => {
                self.images_picked(Some(vec![
                    r"D:\TB520FU_ROW_OPEN_USER_Q29300.0_A17_ZUI_18.5.10.037_ST_260929\image\boot.img".into(),
                    r"D:\TB520FU_ROW_OPEN_USER_Q29300.0_A17_ZUI_18.5.10.037_ST_260929\image\recovery.img".into(),
                ]));
            }
            AdvancedMessage::PickImages => {
                self.activity = Some(Activity::Dialog);
                // Start where the latest image was.
                let start = self
                    .advanced
                    .images
                    .iter()
                    .chain(&self.preferences.recent_images)
                    .filter_map(|path| path.parent())
                    .find(|folder| folder.is_dir())
                    .map(std::path::Path::to_path_buf);
                return Task::perform(
                    async move {
                        let mut dialog = rfd::AsyncFileDialog::new();
                        if let Some(start) = start {
                            dialog = dialog.set_directory(start);
                        }
                        let files = dialog
                            .add_filter("Image", &["img"])
                            .add_filter("*", &["*"])
                            .pick_files()
                            .await?;
                        Some(files.iter().map(|f| f.path().to_owned()).collect())
                    },
                    |paths| Message::Advanced(AdvancedMessage::ImagesPicked(paths)),
                );
            }
            AdvancedMessage::ImagesPicked(_) => {}
            AdvancedMessage::RecentImage(path) => self.images_picked(Some(vec![path])),
            AdvancedMessage::ForgetImage(path) => {
                if self.preferences.forget_image(&path) {
                    self.save_preferences();
                }
            }
            AdvancedMessage::Inspect if self.advanced.images.is_empty() => {}
            AdvancedMessage::Inspect => {
                self.error = None;
                self.advanced.report = None;
                if self.demo {
                    self.images_reported(Ok(DEMO_REPORT.into()));
                } else {
                    self.activity = Some(Activity::Inspect);
                    worker::inspect_images(self.tx.clone(), self.advanced.images.clone());
                }
            }
            AdvancedMessage::Report(action) => {
                // Read-only: only selecting and scrolling pass through.
                if let Some(report) = &mut self.advanced.report
                    && !action.is_edit()
                {
                    report.perform(action);
                }
            }
            AdvancedMessage::Convert => {
                if let (Some(source), Some(output)) = (
                    self.advanced.xml_source.clone(),
                    self.advanced.xml_output.clone(),
                ) {
                    self.error = None;
                    self.advanced.xml_done = None;
                    if self.demo {
                        self.xml_converted(Ok((14, output)));
                    } else {
                        self.activity = Some(Activity::Inspect);
                        worker::convert_xml(self.tx.clone(), source, output);
                    }
                }
            }
            AdvancedMessage::Query(query) => self.advanced.query = query,
            AdvancedMessage::SelectedOnly(only) => self.advanced.selected_only = only,
            AdvancedMessage::Sort(column) => {
                self.advanced.sort = match self.advanced.sort {
                    Some((sorted, false)) if sorted == column => Some((column, true)),
                    Some((sorted, true)) if sorted == column => None,
                    _ => Some((column, false)),
                };
            }
            AdvancedMessage::Select(index, selected) => {
                if let Some(row) = self.row(index) {
                    row.selected = selected;
                }
            }
            AdvancedMessage::SelectShown(selected) => {
                for index in self.advanced.shown(self.page) {
                    if let Some(row) = self.row(index) {
                        row.selected = selected;
                    }
                }
            }
            AdvancedMessage::Erase(index) => {
                if let Some(row) = self.row(index) {
                    row.plan = Some(Plan::Erase);
                }
            }
            AdvancedMessage::Clear(index) => {
                if let Some(row) = self.row(index) {
                    row.plan = None;
                }
            }
            AdvancedMessage::Rescan => {
                self.advanced.rows = None;
                self.error = None;
            }
            AdvancedMessage::Cancel => {
                self.error = None;
                if self.device.snapshot.mode != crate::device::Mode::Edl {
                    // It already left EDL.
                    self.advanced.rows = None;
                } else if self.demo {
                    self.left_edl(Ok(()));
                } else if let Some(loader) = self.loader.clone() {
                    self.logs.clear();
                    self.activity = Some(Activity::Edl);
                    worker::leave_edl(self.tx.clone(), loader, self.state_path.clone());
                }
            }
            AdvancedMessage::ReviewClose => {
                self.advanced.review = false;
                self.agreed = false;
            }
        }
        Task::none()
    }
    fn row(&mut self, index: usize) -> Option<&mut Row> {
        self.advanced.rows.as_mut()?.get_mut(index)
    }
}

const DEMO_REPORT: &str = "Demo/image/boot.img\n\nFooter version:           1.0\nImage size:               100663296 bytes\nRollback Index:           1775347200\nDescriptors:\n    Hash descriptor:\n      Partition Name:        boot";
pub(super) fn demo_partitions() -> Vec<Partition> {
    [
        (0, "persist", 8, 8192),
        (0, "misc", 8200, 256),
        (0, "metadata", 8456, 16384),
        (0, "super", 24840, 3_145_728),
        (0, "userdata", 3_170_568, 55_000_000),
        (1, "xbl_a", 6, 896),
        (4, "vendor_boot_a", 16390, 24576),
        (4, "boot_a", 40966, 24576),
        (4, "recovery_a", 65542, 25600),
        (4, "vbmeta_a", 91142, 16),
        (4, "devinfo", 91158, 1),
    ]
    .into_iter()
    .map(|(lun, name, start_sector, num_sectors)| Partition {
        name: name.into(),
        lun,
        start_sector,
        num_sectors,
    })
    .collect()
}

/// The report lines its values up with spaces. Windows' default monospace font
/// has serifs, so its usual one is named.
const REPORT_FONT: iced::Font = if cfg!(windows) {
    iced::Font::with_name("Consolas")
} else {
    iced::Font::MONOSPACE
};

fn send(message: AdvancedMessage) -> Message {
    Message::Advanced(message)
}
fn back(app: &App) -> Element<'_, Message> {
    action(app.tr("editor_back"), Message::Back, !app.busy())
        .style(soft_style)
        .into()
}
/// The list of the advanced tasks.
pub(super) fn page(app: &App) -> (Element<'_, Message>, Element<'_, Message>) {
    let task =
        |name: &'static str, detail: &'static str, message: Message, enabled: bool, risky: bool| {
            let enabled = enabled && !app.busy();
            let color = match (enabled, risky) {
                (false, _) => muted(),
                (true, true) => fluent::p().danger,
                (true, false) => ink(),
            };
            let mut heading = row![].spacing(8).align_y(Alignment::Center);
            if risky {
                heading = heading.push(icon(glyph::WARNING).size(16).color(color));
            }
            button(
                row![
                    column![
                        heading.push(label(name).size(15).color(color)),
                        small(detail)
                    ]
                    .spacing(4)
                    .width(Fill),
                    icon(glyph::CHEVRON).size(12).color(muted())
                ]
                .spacing(16)
                .align_y(Alignment::Center),
            )
            .padding([14, 16])
            .width(Fill)
            .on_press_maybe(enabled.then_some(message))
            .style(|theme, status| {
                let mut style = fluent::subtle_style(theme, status);
                style.border.radius = 0.0.into();
                style
            })
            .into()
        };
    let open = |page| send(AdvancedMessage::Open(page));
    let writable = !app.device.unsupported_model() && !app.device.dump_only();
    let content = column![
        title(app, "view_advanced_tasks", "view_advanced_description"),
        group(vec![
            task(
                app.tr("view_image_info"),
                app.tr("view_image_info_description"),
                open(Page::ImageInfo),
                true,
                false,
            ),
            task(
                app.tr("view_convert_xml"),
                app.tr("view_convert_xml_description"),
                open(Page::ConvertXml),
                true,
                false,
            ),
            task(
                app.tr("view_partition_dump"),
                app.tr("view_partition_dump_description"),
                open(Page::PartitionDump),
                true,
                false,
            ),
            // The tasks that write to the device come last, marked as risky.
            task(
                app.tr("view_partition_flash"),
                app.tr("view_partition_flash_description"),
                open(Page::PartitionFlash),
                true,
                true,
            ),
            // Works like LTBox's: the connected model is not checked.
            task(
                app.tr("view_simple_firmware_flashing"),
                app.tr("view_simple_flash_description"),
                Message::Simple,
                true,
                true,
            ),
            task(
                app.tr("view_edit_deviceinfo"),
                app.tr("view_read_the_device_s_deviceinfo_in"),
                Message::Edit,
                writable,
                true,
            ),
        ]),
    ]
    .spacing(16);
    (content.into(), space().into())
}
/// How many chosen images are named before the rest is only counted.
const NAMES_SHOWN: usize = 8;
pub(super) fn image_info(app: &App) -> (Element<'_, Message>, Element<'_, Message>) {
    let mut content =
        column![title(app, "view_image_info", "view_image_info_description")].spacing(16);
    let images = &app.advanced.images;
    let text = |value: String| {
        label(value)
            .size(14)
            .color(muted())
            .wrapping(widget::text::Wrapping::WordOrGlyph)
    };
    let mut names: Vec<_> = images
        .iter()
        .take(NAMES_SHOWN)
        .map(|path| path.file_name().unwrap_or_default().to_string_lossy())
        .collect();
    if images.len() > NAMES_SHOWN {
        names.push(format!("… (+{})", images.len() - NAMES_SHOWN).into());
    }
    let mut chosen = column![].spacing(2);
    if names.is_empty() {
        chosen = chosen.push(text(app.tr("view_not_selected").into()));
    } else {
        chosen = chosen.push(text(names.join(", ")).color(ink()));
    }
    // The file dialog chooses files of one folder.
    if let Some(folder) = images.first().and_then(|path| path.parent()) {
        chosen = chosen.push(
            text(short_path(folder, value_width(app, 120.0)))
                .size(13)
                .wrapping(widget::text::Wrapping::None),
        );
    }
    let chosen = group_row(
        app.tr("view_image_files"),
        chosen.into(),
        Some(
            action(
                app.tr("view_choose_file"),
                send(AdvancedMessage::PickImages),
                !app.busy(),
            )
            .into(),
        ),
    );
    content = content.push(group(vec![chosen]));
    if app.activity == Some(Activity::Inspect) {
        content = content.push(small(app.tr("view_inspecting_images")));
    }
    if let Some(report) = &app.advanced.report {
        content = content.push(
            text_editor(report)
                .on_action(|action| send(AdvancedMessage::Report(action)))
                .font(REPORT_FONT)
                .size(13)
                .padding(12)
                .height(Fill)
                // Long paths and hashes have no spaces to break at.
                .wrapping(iced::widget::text::Wrapping::Glyph),
        );
    } else {
        content = content.extend(recent_files(
            app,
            &app.preferences.recent_images,
            |path| send(AdvancedMessage::RecentImage(path)),
            |path| send(AdvancedMessage::ForgetImage(path)),
        ));
    }
    let mut buttons = row![space().width(Fill), back(app)].spacing(12);
    if app.advanced.report.is_some() {
        buttons = buttons.push(
            action(
                app.tr("view_save_report"),
                Message::Pick(Picker::ImageReport),
                !app.busy(),
            )
            .style(soft_style),
        );
    }
    buttons = buttons.push(action(
        app.tr("view_inspect"),
        send(AdvancedMessage::Inspect),
        !app.busy() && !images.is_empty(),
    ));
    (content.into(), buttons.into())
}
pub(super) fn convert_xml(app: &App) -> (Element<'_, Message>, Element<'_, Message>) {
    let advanced = &app.advanced;
    let mut content = column![
        title(app, "view_convert_xml", "view_convert_xml_description"),
        group(vec![
            path_row(
                app,
                app.tr("view_x_file_folder"),
                advanced.xml_source.as_deref(),
                app.tr("settings_choose_folder"),
                Picker::XmlSource,
            ),
            path_row(
                app,
                app.tr("view_save_location"),
                advanced.xml_output.as_deref(),
                app.tr("settings_choose_folder"),
                Picker::XmlOutput,
            ),
        ]),
    ]
    .spacing(16);
    if app.activity == Some(Activity::Inspect) {
        content = content.push(small(app.tr("view_converting_files")));
    }
    if let Some((count, folder)) = &advanced.xml_done {
        content = content
            .push(infobar(
                Severity::Success,
                app.tr("view_xml_files_converted")
                    .replace("{count}", &count.to_string()),
            ))
            .push(row![
                space().width(Fill),
                action(
                    app.tr("view_open_folder"),
                    Message::OpenFolder(folder.clone()),
                    true
                )
                .style(soft_style)
            ]);
    }
    let ready = !app.busy() && advanced.xml_source.is_some() && advanced.xml_output.is_some();
    (
        content.into(),
        row![
            space().width(Fill),
            back(app),
            action(
                app.tr("view_start_conversion"),
                send(AdvancedMessage::Convert),
                ready
            )
        ]
        .spacing(12)
        .into(),
    )
}

const LUN_WIDTH: f32 = 48.0;
const START_WIDTH: f32 = 92.0;
const SIZE_WIDTH: f32 = 80.0;
const CHECK_WIDTH: f32 = 28.0;

pub(super) fn partitions(app: &App) -> (Element<'_, Message>, Element<'_, Message>) {
    let flash = app.page == Page::PartitionFlash;
    let mut content = column![if flash {
        title(
            app,
            "view_partition_flash",
            "view_partition_flash_description",
        )
    } else {
        title(
            app,
            "view_partition_dump",
            "view_partition_dump_description",
        )
    }]
    .spacing(14);
    // The list has the page to itself; a dump only asks for a location that is
    // missing because the flash page read the partitions.
    let listed = app.advanced.rows.is_some();
    let mut setup = vec![];
    if !listed {
        setup.push(loader_row(app));
    }
    if !flash && (!listed || app.preferences.dump_root.is_none()) {
        setup.push(path_row(
            app,
            app.tr("view_save_location"),
            app.preferences.dump_root.as_deref(),
            app.tr("settings_choose_folder"),
            Picker::DumpRoot,
        ));
    }
    if !setup.is_empty() {
        content = content.push(group(setup));
    }
    if app.activity == Some(Activity::Edl) {
        content = content
            .push(small(app.tr("view_working_in_edl")))
            .push(logs_with_height(app, Fill))
            .height(Fill);
    } else if !listed {
        content = content.push(note(app.tr("view_partition_scan_note"), false));
    } else {
        content = content.push(table(app));
    }
    let mut start = action(
        if !listed {
            app.tr("view_read_partitions")
        } else if flash {
            app.tr("view_review_partition_changes")
        } else {
            app.tr("view_start_dump")
        },
        Message::Start,
        app.can_start(),
    );
    if flash && listed {
        start = start.style(fluent::danger_style);
    }
    let leave = if !listed {
        back(app)
    } else {
        action(
            app.tr("archive_cancel"),
            send(AdvancedMessage::Cancel),
            !app.busy() && app.deferred.is_none(),
        )
        .style(soft_style)
        .into()
    };
    (content.into(), start_footer(app, [leave, start.into()]))
}
fn cell<'a>(value: impl Into<String>, width: f32) -> widget::Text<'a> {
    label(value).size(13).color(muted()).width(width)
}
/// A narrow window leaves the start sector out beside the flash buttons, so
/// that the partition names stay readable.
fn shows_start(app: &App) -> bool {
    app.page != Page::PartitionFlash || app.window_width >= 1000.0
}
/// The search, the filter and the partitions with their choices.
fn table(app: &App) -> Element<'_, Message> {
    let advanced = &app.advanced;
    let flash = app.page == Page::PartitionFlash;
    let rows = advanced.rows.as_deref().unwrap_or_default();
    let shown = advanced.shown(app.page);
    let chosen = advanced.chosen(app.page);
    let bytes = chosen
        .iter()
        .filter(|row| row.plan != Some(Plan::Erase) || !flash)
        .map(|row| match &row.plan {
            Some(Plan::Write(path)) if flash => std::fs::metadata(path).map_or(0, |f| f.len()),
            _ => row.size(),
        })
        .sum();
    let tools = row![
        widget::text_input(app.tr("view_search_partitions"), &advanced.query)
            .id(SEARCH)
            .on_input(|text| send(AdvancedMessage::Query(text)))
            .padding(8)
            .width(Fill),
        checkbox(advanced.selected_only)
            .label(app.tr("view_selected_only"))
            .on_toggle(|only| send(AdvancedMessage::SelectedOnly(only))),
        action(
            app.tr("view_read_partitions_again"),
            send(AdvancedMessage::Rescan),
            !app.busy()
        )
        .style(soft_style),
    ]
    .spacing(12)
    .align_y(Alignment::Center);
    let heading = |name: &'static str, column: Column| {
        let mark = match advanced.sort {
            Some((sorted, false)) if sorted == column => " ↑",
            Some((sorted, true)) if sorted == column => " ↓",
            _ => "",
        };
        button(small(format!("{name}{mark}")).wrapping(widget::text::Wrapping::None))
            .padding(0)
            .style(fluent::subtle_style)
            .on_press(send(AdvancedMessage::Sort(column)))
    };
    let mut head = row![].spacing(8).align_y(Alignment::Center);
    if !flash {
        let all = !shown.is_empty() && shown.iter().all(|&i| rows[i].selected);
        head = head.push(
            container(checkbox(all).on_toggle(|all| send(AdvancedMessage::SelectShown(all))))
                .width(CHECK_WIDTH),
        );
    }
    head = head
        .push(heading("LUN", Column::Lun).width(LUN_WIDTH))
        .push(heading(app.tr("view_partition_name"), Column::Name).width(Fill))
        .push(
            shows_start(app)
                .then(|| heading(app.tr("view_start_sector"), Column::Start).width(START_WIDTH)),
        )
        .push(heading(app.tr("view_partition_size"), Column::Size).width(SIZE_WIDTH));
    if flash {
        // Lines the heading up with the rows' buttons.
        head = head.push(space().width(CONTROLS_WIDTH));
    }
    let mut lines = vec![container(head).padding([10, 16]).width(Fill).into()];
    for &index in &shown {
        lines.push(partition_row(app, index, &rows[index], flash));
    }
    column![
        tools,
        small(format!(
            "{}: {} / {} · {}",
            app.tr("view_selected"),
            chosen.len(),
            rows.len(),
            ltbox_core::log_format::bytes(bytes)
        )),
        group(lines),
    ]
    .spacing(10)
    .into()
}
const CONTROLS_WIDTH: f32 = 210.0;
fn plan_text<'a>(app: &App, plan: &Plan) -> widget::Text<'a> {
    match plan {
        Plan::Write(path) => label(format!(
            "← {}",
            path.file_name().unwrap_or_default().to_string_lossy()
        ))
        .color(accent()),
        Plan::Erase => label(app.tr("view_will_be_erased")).color(danger()),
    }
    .size(13)
    .wrapping(widget::text::Wrapping::WordOrGlyph)
}
fn partition_row<'a>(
    app: &'a App,
    index: usize,
    item: &'a Row,
    flash: bool,
) -> Element<'a, Message> {
    let partition = &item.partition;
    let mut line = row![].spacing(8).align_y(Alignment::Center);
    if !flash {
        line = line.push(
            container(
                checkbox(item.selected)
                    .on_toggle(move |on| send(AdvancedMessage::Select(index, on))),
            )
            .width(CHECK_WIDTH),
        );
    }
    let mut name = column![
        label(partition.name.as_str())
            .size(14)
            .wrapping(widget::text::Wrapping::WordOrGlyph)
    ]
    .spacing(2)
    .width(Fill);
    if flash && let Some(plan) = &item.plan {
        name = name.push(plan_text(app, plan));
    }
    line = line
        .push(cell(partition.lun.to_string(), LUN_WIDTH))
        .push(name)
        .push(shows_start(app).then(|| cell(partition.start_sector.to_string(), START_WIDTH)))
        .push(cell(ltbox_core::log_format::bytes(item.size()), SIZE_WIDTH));
    if flash {
        let control = |name: &'static str, message: Message| {
            button(label(name).size(13))
                .padding([5, 10])
                .style(soft_style)
                .on_press_maybe((!app.busy()).then_some(message))
        };
        let mut controls = row![
            space().width(Fill),
            control(
                app.tr("view_choose_file"),
                Message::Pick(Picker::PartitionImage(index))
            )
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .width(CONTROLS_WIDTH);
        controls = if item.plan.is_some() {
            controls.push(
                button(icon(glyph::CLOSE).size(11).color(muted()))
                    .padding([8, 10])
                    .style(fluent::subtle_style)
                    .on_press(send(AdvancedMessage::Clear(index))),
            )
        } else {
            controls.push(
                control(app.tr("view_erase"), send(AdvancedMessage::Erase(index)))
                    .style(fluent::danger_outline_style),
            )
        };
        line = line.push(controls);
    }
    container(line).padding([8, 16]).width(Fill).into()
}
/// Every write and erase, agreed to before the flash starts.
pub(super) fn review(app: &App) -> widget::Container<'_, Message> {
    let mut list = column![].spacing(10).width(Fill);
    for row in app.advanced.chosen(Page::PartitionFlash) {
        if let Some(plan) = &row.plan {
            list = list.push(
                row![
                    label(format!(
                        "{} (LUN {})",
                        row.partition.name, row.partition.lun
                    ))
                    .size(14)
                    .width(210),
                    container(plan_text(app, plan)).width(Fill),
                ]
                .spacing(12),
            );
        }
    }
    // A problem with the device shows here, over the page's own footer.
    let issue = app
        .start_issue()
        .and_then(|(severity, reason)| severity.map(|severity| infobar(severity, reason)));
    let mut content = column![
        row![
            icon(glyph::WARNING).size(22).color(danger()),
            label(app.tr("view_review_partition_changes")).size(25)
        ]
        .spacing(12)
        .align_y(Alignment::Center),
        container(
            scrollable(container(list).padding(pad(0, 14, 0, 0)))
                .direction(fluent::thin_scrollbar())
                .style(fluent::scroll_style)
        )
        .max_height(260),
        label(app.tr("view_partition_changes_cannot_be_undone")).size(14),
        checkbox(app.agreed)
            .label(app.tr("view_partition_changes_agree"))
            .on_toggle(Message::Agree),
    ]
    .spacing(16);
    if let Some(issue) = issue {
        content = content.push(issue);
    }
    if let Some(error) = &app.error {
        content = content.push(infobar(Severity::Error, error.clone()));
    }
    panel(
        content.push(
            row![
                space().width(Fill),
                action(
                    app.tr("archive_cancel"),
                    send(AdvancedMessage::ReviewClose),
                    !app.busy()
                )
                .style(soft_style),
                action(
                    app.tr("view_start_partition_flash"),
                    Message::Start,
                    app.can_start()
                )
                .style(fluent::danger_style),
            ]
            .spacing(12),
        ),
    )
    .style(fluent::warning_dialog_style)
    .max_width(640)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(page: Page) -> App {
        let mut app = App::base(true);
        app.seed_preview("dashboard");
        let _ = app.update(send(AdvancedMessage::Open(page)));
        app.loader = Some("Demo/loader.melf".into());
        app
    }
    fn index(app: &App, name: &str) -> usize {
        let rows = app.advanced.rows.as_ref().unwrap();
        rows.iter().position(|r| r.partition.name == name).unwrap()
    }

    #[test]
    fn partitions_are_read_before_anything_can_be_chosen_or_run() {
        let mut app = open(Page::PartitionDump);
        app.device.snapshot.model = "TB321FU".into();
        app.preferences.dump_root = None;
        assert!(!app.can_start(), "no location to save to");
        app.preferences.dump_root = Some("Demo/dumps".into());
        let _ = app.update(Message::Start);
        assert_eq!(app.page, Page::PartitionDump);
        assert!(app.advanced.rows.is_some());
        assert!(!app.can_start(), "nothing is selected");
        let _ = app.update(send(AdvancedMessage::Query("BOOT".into())));
        let _ = app.update(send(AdvancedMessage::SelectShown(true)));
        let names: Vec<_> = app
            .advanced
            .dump_partitions()
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(names, ["vendor_boot_a", "boot_a"]);
        let _ = app.update(Message::Start);
        assert_eq!(app.run_kind, RunKind::PartitionDump);
        assert_eq!(app.activity, Some(Activity::Run));
    }

    #[test]
    fn a_flash_starts_only_from_an_agreed_review() {
        let mut app = open(Page::PartitionFlash);
        let _ = app.update(Message::Start);
        assert!(!app.can_start(), "nothing is planned");
        let boot = index(&app, "boot_a");
        let _ = app.update(send(AdvancedMessage::Erase(boot)));
        // A dump selection never becomes a change.
        let _ = app.update(send(AdvancedMessage::Select(0, true)));
        assert_eq!(app.advanced.changes().len(), 1);
        let _ = app.update(Message::Start);
        assert!(app.advanced.review && !app.agreed && app.activity.is_none());
        let _ = app.update(Message::Start);
        app.start_verified();
        assert!(app.activity.is_none(), "not agreed yet");
        // The plan cannot change behind the review.
        let _ = app.update(send(AdvancedMessage::Clear(boot)));
        assert_eq!(app.advanced.changes().len(), 1);
        let _ = app.update(Message::Agree(true));
        let _ = app.update(Message::Start);
        assert_eq!(app.run_kind, RunKind::PartitionFlash);
        assert!(!app.advanced.review);
        app.event(Event::Finished(Ok(vec![])));
        assert!(app.advanced.rows.is_none(), "a finished flash is not kept");
    }

    #[test]
    fn the_list_is_gone_after_every_dump_but_stays_after_a_failed_flash() {
        for (page, result, kept) in [
            (Page::PartitionDump, Ok(vec![]), false),
            (Page::PartitionDump, Err("failed".to_string()), false),
            (Page::PartitionFlash, Ok(vec![]), false),
            (Page::PartitionFlash, Err("failed".to_string()), true),
        ] {
            let mut app = open(page);
            app.preferences.dump_root = Some("Demo/dumps".into());
            let _ = app.update(Message::Start);
            if page == Page::PartitionDump {
                let _ = app.update(send(AdvancedMessage::Select(0, true)));
            } else {
                let _ = app.update(send(AdvancedMessage::Erase(0)));
                let _ = app.update(Message::Start);
                let _ = app.update(Message::Agree(true));
            }
            let _ = app.update(Message::Start);
            assert_eq!(app.activity, Some(Activity::Run));
            app.event(Event::Finished(result));
            for page in [Page::PartitionDump, Page::PartitionFlash] {
                let _ = app.update(send(AdvancedMessage::Open(page)));
                assert_eq!(app.partitions_listed(), kept);
            }
        }
    }

    #[test]
    fn closing_the_review_takes_the_consent_back() {
        let mut app = open(Page::PartitionFlash);
        let _ = app.update(Message::Start);
        let _ = app.update(send(AdvancedMessage::Erase(0)));
        let _ = app.update(Message::Start);
        let _ = app.update(Message::Agree(true));
        let _ = app.update(send(AdvancedMessage::ReviewClose));
        let _ = app.update(Message::Start);
        assert!(app.advanced.review && !app.agreed);
    }

    #[test]
    fn a_file_that_cannot_fit_is_refused() {
        let mut app = open(Page::PartitionFlash);
        let _ = app.update(Message::Start);
        let devinfo = index(&app, "devinfo");
        let root = tempfile::tempdir().unwrap();
        for (size, fits) in [(0, false), (4096, true), (4097, false)] {
            let path = root.path().join(format!("{size}.img"));
            std::fs::write(&path, vec![0; size]).unwrap();
            app.error = None;
            app.advanced.rows.as_mut().unwrap()[devinfo].plan = None;
            app.partition_image_picked(devinfo, path);
            assert_eq!(app.advanced.changes().len(), usize::from(fits), "{size}");
            assert_eq!(app.error.is_none(), fits, "{size}");
        }
    }

    #[test]
    fn cancelling_the_list_boots_the_device_only_out_of_edl() {
        use crate::device::Mode;
        for (page, mode, rebooted) in [
            (Page::PartitionDump, None, true),
            (Page::PartitionDump, Some(Mode::Adb), false),
            (Page::PartitionFlash, None, true),
            (Page::PartitionFlash, Some(Mode::Adb), false),
        ] {
            let mut app = open(page);
            app.preferences.dump_root = Some("Demo/dumps".into());
            app.device.snapshot.mode = Mode::Adb;
            let _ = app.update(Message::Start);
            assert_eq!(app.device.snapshot.mode, Mode::Edl);
            if let Some(mode) = mode {
                app.device.snapshot.mode = mode;
            }
            assert!(app.partitions_listed(), "the side menu is locked");
            let _ = app.update(send(AdvancedMessage::Cancel));
            assert!(!app.partitions_listed() && app.advanced.rows.is_none());
            assert_eq!(app.page, page);
            assert_eq!(app.notice.is_some(), rebooted);
        }
    }

    #[test]
    fn the_search_takes_the_keyboard_only_while_nothing_covers_it() {
        for page in [Page::PartitionDump, Page::PartitionFlash] {
            let mut app = open(page);
            app.preferences.dump_root = Some("Demo/dumps".into());
            assert!(!app.partition_search_open(), "nothing is read yet");
            let _ = app.update(Message::Start);
            assert!(app.partition_search_open());
            app.close_warning = true;
            assert!(!app.partition_search_open());
            app.close_warning = false;
            app.advanced.review = true;
            assert!(!app.partition_search_open());
            app.advanced.review = false;
            app.activity = Some(Activity::Edl);
            assert!(!app.partition_search_open());
            app.activity = None;
            let _ = app.update(Message::Back);
            assert!(!app.partition_search_open());
        }
    }

    #[test]
    fn columns_sort_both_ways_and_then_not_at_all() {
        let mut app = open(Page::PartitionDump);
        app.preferences.dump_root = Some("Demo/dumps".into());
        let _ = app.update(Message::Start);
        let first = |app: &App| app.advanced.shown(app.page)[0];
        let _ = app.update(send(AdvancedMessage::Sort(Column::Size)));
        assert_eq!(first(&app), index(&app, "devinfo"));
        let _ = app.update(send(AdvancedMessage::Sort(Column::Size)));
        assert_eq!(first(&app), index(&app, "userdata"));
        let _ = app.update(send(AdvancedMessage::Sort(Column::Size)));
        assert_eq!(first(&app), 0);
    }

    #[test]
    fn images_are_chosen_then_inspected_and_forgotten_when_the_page_opens_again() {
        let mut app = open(Page::ImageInfo);
        let _ = app.update(send(AdvancedMessage::Inspect));
        assert!(app.advanced.report.is_none(), "nothing is chosen");
        let _ = app.update(send(AdvancedMessage::PickImages));
        assert_eq!(app.advanced.images.len(), 2);
        assert!(app.advanced.report.is_none());
        assert!(app.preferences.recent_images.is_empty());
        // A cancelled dialog keeps the choice.
        let _ = app.update(send(AdvancedMessage::ImagesPicked(None)));
        let _ = app.update(send(AdvancedMessage::Inspect));
        assert!(app.advanced.report.is_some());
        assert_eq!(app.preferences.recent_images, app.advanced.images);

        let recent = app.preferences.recent_images[1].clone();
        let _ = app.update(send(AdvancedMessage::Open(Page::ImageInfo)));
        assert!(app.advanced.images.is_empty() && app.advanced.report.is_none());
        let _ = app.update(send(AdvancedMessage::RecentImage(recent.clone())));
        assert_eq!(app.advanced.images, std::slice::from_ref(&recent));
        let _ = app.update(send(AdvancedMessage::ForgetImage(recent)));
        assert_eq!(app.preferences.recent_images.len(), 1);
    }

    #[test]
    fn closing_while_the_partitions_are_read_asks_first() {
        let mut app = open(Page::PartitionDump);
        app.activity = Some(Activity::Edl);
        let _ = app.update(Message::Close);
        assert!(app.close_warning);
        drop(app.view());
        // The question goes away with the work it is about.
        app.event(Event::Partitions(Ok(demo_partitions())));
        assert!(!app.close_warning && app.activity.is_none());
    }

    #[test]
    fn the_task_pages_go_back_to_the_list() {
        for page in [
            Page::ImageInfo,
            Page::ConvertXml,
            Page::PartitionDump,
            Page::PartitionFlash,
        ] {
            let mut app = open(page);
            let _ = app.update(Message::Back);
            assert_eq!(app.page, Page::Advanced);
        }
        // The two tasks with their own messages belong to the list too.
        let mut app = open(Page::Advanced);
        let _ = app.update(Message::Edit);
        assert_eq!(app.page, Page::Edit);
        let _ = app.update(Message::TaskNoticeClose(false));
        assert_eq!(app.page, Page::Advanced);
        for message in [Message::Edit, Message::Simple] {
            let _ = app.update(message);
            assert!(matches!(app.page, Page::Edit | Page::Simple));
            let _ = app.update(Message::Back);
            assert_eq!(app.page, Page::Advanced);
        }
    }
}
