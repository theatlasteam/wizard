use rune::{Color, Cursor, El, ScrollSpec, TextStyle, col, el, row, text};
use rune_kit::{Badge, Button, ButtonVariant, ControlSize, Divider, Kit};
use wizard_fw::{FirmwarePackage, Md5Status, PartitionInfo};

use crate::format::{format_bytes, format_hex_addr, md5_badge, partition_role_badge};
use crate::state::State;
use crate::theme::SAMSUNG_CYAN;
use crate::widgets::{detail_cell, section_heading};

pub fn view(s: &State, k: &Kit) -> El {
    let Some(fw) = s.current_firmware() else {
        return col()
            .w_full()
            .h_full()
            .center()
            .gap(6.0)
            .child(
                text("No Firmware Package Loaded")
                    .font(k.ty.body_medium)
                    .color(k.c.text_base),
            )
            .child(
                text("Place Samsung Odin .tar.md5, .tar, or .zip packages in /mnt/Files/wizard/testdata/")
                    .font(k.ty.text_xsmall)
                    .color(k.c.text_muted),
            );
    };

    let selected = fw
        .partitions
        .get(s.selected_partition)
        .or_else(|| fw.partitions.first());

    col()
        .key("inspector-view")
        .w_full()
        .h_full()
        .min_h(0.0)
        .px(24.0)
        .py(20.0)
        .gap(16.0)
        .child(top_bar(s, k, fw))
        .child(partition_table(k, fw, s.selected_partition))
        .child(detail_bar(k, fw, selected))
}

fn firmware_tab_label(fw: &FirmwarePackage) -> String {
    let model = fw.model_code.as_deref().unwrap_or(&fw.file_name);
    if let Some(slot) = &fw.odin_slot {
        format!("{model} ({slot})")
    } else {
        model.to_string()
    }
}

fn top_bar(s: &State, k: &Kit, fw: &FirmwarePackage) -> El {
    let mut switcher = row().items_center().gap(6.0);
    for (idx, item) in s.firmwares.iter().enumerate() {
        let active = idx == s.active_fw;
        let label = firmware_tab_label(item);
        let btn = Button::new(label)
            .variant(if active {
                ButtonVariant::Neutral
            } else {
                ButtonVariant::GhostMuted
            })
            .control_size(ControlSize::Large)
            .pressed(active)
            .on_press(move |s: &mut State| s.select_firmware(idx))
            .build(k)
            .key(format!("insp-fw-{idx}"));
        switcher = switcher.child(btn);
    }

    let (md5_label, md5_variant) = md5_badge(&fw.md5_status);
    let mut parts: Vec<String> = Vec::new();
    if let Some(code) = &fw.model_code {
        parts.push(code.clone());
    }
    if let Some(name) = &fw.model_name {
        parts.push(name.clone());
    }
    if let Some(arch) = &fw.architecture {
        parts.push(arch.clone());
    }
    if let Some(slot) = &fw.odin_slot {
        parts.push(slot.clone());
    }
    parts.push(format_bytes(fw.file_size));
    let meta_inline = parts.join(" • ");

    col()
        .w_full()
        .gap(12.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(switcher)
                .child(
                    Button::new("Boot TouchWiz")
                        .variant(ButtonVariant::Contrast)
                        .control_size(ControlSize::Large)
                        .on_press(|s: &mut State| s.open_in_emulator())
                        .build(k)
                        .key("boot-in-emulator"),
                ),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(12.0)
                .child(
                    row()
                        .items_center()
                        .gap(10.0)
                        .min_w(0.0)
                        .child(
                            text(meta_inline)
                                .font(TextStyle::new(12.5, 480.0))
                                .color(k.c.text_muted)
                                .single_line()
                                .elide_middle(),
                        )
                        .child(Badge::new(md5_label).variant(md5_variant).build(k)),
                )
                .child(
                    text(format!("{} partitions", fw.partitions.len()))
                        .font(TextStyle::new(11.5, 480.0).mono().features("'tnum' 1"))
                        .color(k.c.text_faint)
                        .single_line(),
                ),
        )
}

fn partition_table(k: &Kit, fw: &FirmwarePackage, selected_idx: usize) -> El {
    let header = row()
        .w_full()
        .px(18.0)
        .py(11.0)
        .fill(k.c.layer_02)
        .items_center()
        .gap(16.0)
        .child(el().w(260.0).child(section_heading(k, "PARTITION")))
        .child(el().w(124.0).child(section_heading(k, "ROLE")))
        .child(
            row()
                .w(104.0)
                .justify_end()
                .child(section_heading(k, "SIZE")),
        )
        .child(el().w(16.0))
        .child(el().grow(1.0).min_w(0.0).child(section_heading(k, "HEADER / MAGIC")));

    let mut rows = col().w_full();
    for (idx, part) in fw.partitions.iter().enumerate() {
        let is_selected = idx == selected_idx;
        let (role_label, role_variant) = partition_role_badge(part.kind);
        let summary = partition_summary(part);

        let part_row = row()
            .key(format!("part-row-{idx}"))
            .w_full()
            .px(18.0)
            .py(12.0)
            .items_center()
            .gap(16.0)
            .fill(if is_selected { k.c.pressed } else { Color::TRANSPARENT })
            .hover_fill(if is_selected { k.c.pressed } else { k.c.hover })
            .border_sides(
                if is_selected {
                    [0.0, 0.0, 1.0, 2.0]
                } else {
                    [0.0, 0.0, 1.0, 0.0]
                },
                if is_selected {
                    SAMSUNG_CYAN
                } else {
                    k.c.border_muted
                },
            )
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut State| s.select_partition(idx))
            .child(
                row().w(260.0).min_w(0.0).child(
                    text(part.name.clone())
                        .font(TextStyle::new(12.5, if is_selected { 600.0 } else { 460.0 }).mono())
                        .color(if is_selected { k.c.text_base } else { k.c.text_muted })
                        .single_line()
                        .elide_middle(),
                ),
            )
            .child(
                row()
                    .w(124.0)
                    .child(Badge::new(role_label).variant(role_variant).mono().build(k)),
            )
            .child(
                row().w(104.0).justify_end().child(
                    text(format_bytes(part.size))
                        .font(TextStyle::new(12.0, 480.0).mono().features("'tnum' 1"))
                        .color(k.c.text_base)
                        .single_line(),
                ),
            )
            .child(el().w(16.0))
            .child(
                el().grow(1.0).min_w(0.0).child(
                    text(summary)
                        .font(TextStyle::new(12.0, 440.0).mono())
                        .color(if is_selected { SAMSUNG_CYAN } else { k.c.text_faint })
                        .single_line()
                        .elide_middle(),
                ),
            );
        rows = rows.child(part_row);
    }

    col()
        .key("partition-table")
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .fill(k.c.layer_01)
        .radius(k.radius.lg)
        .continuous_corners()
        .border(1.0, k.c.border_muted)
        .clip_rounded(k.radius.lg)
        .child(header)
        .child(Divider::horizontal().build(k))
        .child(
            col()
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .scroll(ScrollSpec { stick_bottom: false })
                .child(rows),
        )
}

fn partition_summary(part: &PartitionInfo) -> String {
    if let Some(boot) = &part.boot_img {
        let ver = boot.os_version_string.as_deref().unwrap_or("Android");
        return format!(
            "{} v{} • {} • kernel {}",
            boot.magic,
            boot.header_version,
            ver,
            format_bytes(u64::from(boot.kernel_size))
        );
    }
    if let Some(sparse) = &part.sparse {
        return format!(
            "Sparse v{}.{} • {} blocks ({} raw)",
            sparse.major_version,
            sparse.minor_version,
            sparse.total_blks,
            format_bytes(sparse.uncompressed_bytes)
        );
    }
    if let Some(pit) = &part.pit {
        return format!(
            "PIT {} entries • {} / {}",
            pit.entry_count, pit.gang_name, pit.project_name
        );
    }
    if !part.magic_hex.is_empty() {
        part.magic_hex.clone()
    } else {
        "Raw image binary".to_string()
    }
}

fn detail_bar(k: &Kit, fw: &FirmwarePackage, selected: Option<&PartitionInfo>) -> El {
    let Some(part) = selected else {
        return el();
    };

    let magic_val = if part.magic_hex.is_empty() {
        "—".to_string()
    } else {
        part.magic_hex.clone()
    };

    let container_val = fw
        .archive_name
        .clone()
        .unwrap_or_else(|| fw.file_name.clone());

    let parsed_val = if let Some(boot) = &part.boot_img {
        format!(
            "BootImg v{} • kernel {} @ {} • page {} B",
            boot.header_version,
            format_bytes(u64::from(boot.kernel_size)),
            format_hex_addr(boot.kernel_addr),
            boot.page_size,
        )
    } else if let Some(sparse) = &part.sparse {
        format!(
            "Android Sparse v{}.{} • {} chunks • {} raw",
            sparse.major_version,
            sparse.minor_version,
            sparse.total_chunks,
            format_bytes(sparse.uncompressed_bytes),
        )
    } else if let Some(pit) = &part.pit {
        format!(
            "PIT {} ({} entries) • {} / {}",
            format_hex_addr(pit.magic),
            pit.entry_count,
            if pit.gang_name.is_empty() { "—" } else { &pit.gang_name },
            if pit.project_name.is_empty() { "—" } else { &pit.project_name },
        )
    } else {
        let md5_short = match &fw.md5_status {
            Md5Status::Valid { expected, .. } => {
                format!("MD5 {}", &expected[..expected.len().min(10)])
            }
            Md5Status::Skipped { .. } => "MD5 skipped".to_string(),
            Md5Status::Mismatch { .. } => "MD5 mismatch".to_string(),
            Md5Status::NotPresent => "No MD5 trailer".to_string(),
        };
        format!("Raw {} binary • {md5_short}", part.kind)
    };

    row()
        .key("partition-detail-bar")
        .w_full()
        .px(18.0)
        .py(14.0)
        .gap(20.0)
        .items_stretch()
        .fill(k.c.layer_01)
        .radius(k.radius.lg)
        .continuous_corners()
        .border(1.0, k.c.border_muted)
        .child(detail_cell(k, "MAGIC", magic_val, true).w(176.0))
        .child(Divider::vertical().build(k))
        .child(detail_cell(k, "CONTAINER", container_val, true).w(360.0))
        .child(Divider::vertical().build(k))
        .child(detail_cell(k, "PARSED HEADER", parsed_val, true).grow(1.0))
}
