use rune::{Color, Cursor, El, ScrollSpec, TextStyle, col, el, row, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Divider, Kit, SegmentedControl,
    SegmentedMetrics,
};
use wizard_fw::{FirmwarePackage, Md5Status, PartitionInfo};

use crate::format::{
    format_bytes, format_hex_addr, format_magic_bytes, format_magic_hex_compact, md5_badge,
    partition_role_badge, partition_role_badge_el, partition_segment_color,
};
use crate::state::State;
use crate::theme::SAMSUNG_ACCENT;
use crate::widgets::{detail_cell, section_heading, status_dot};

pub fn view(s: &State, k: &Kit) -> El {
    let Some(fw) = s.current_firmware() else {
        return col()
            .w_full()
            .h_full()
            .center()
            .gap(8.0)
            .child(
                text("No Firmware Package Loaded")
                    .font(k.ty.body_medium)
                    .color(k.c.text_base),
            )
            .child(
                text("Drop Samsung Odin .tar.md5, .tar, or .zip packages into firmware/ or roms/ next to the wizard executable.")
                    .font(k.ty.text_xsmall)
                    .color(k.c.text_muted),
            )
            .child(
                el().pt(4.0).child(
                    Button::new("Rescan")
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Regular)
                        .on_press(|s: &mut State| s.rescan_library())
                        .build(k)
                        .key("insp-rescan-btn"),
                ),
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
        .py(18.0)
        .gap(14.0)
        .child(top_bar(s, k, fw))
        .child(partition_table(k, fw, s.selected_partition))
        .child(detail_card(k, fw, selected))
        .child(image_layout_card(k, fw, s.selected_partition))
        .child(el().grow(1.0))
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
    let labels: Vec<String> = s.firmwares.iter().map(firmware_tab_label).collect();
    let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let mut seg_kit = k.clone();
    seg_kit.metrics.segmented = Some(SegmentedMetrics {
        height: 28.0,
        padding_x: 12.0,
        radius: k.radius.md,
        inset: 2.0,
        gap: 0.0,
    });
    let switcher = SegmentedControl::new(&label_refs, Some(s.active_fw))
        .key("insp-fw-seg")
        .label("Firmware package")
        .fit()
        .on_pick(|s: &mut State, idx: usize, _tx| {
            s.select_firmware(idx);
        })
        .build(&seg_kit);

    let unpacked: u64 = fw.partitions.iter().map(|p| p.size).sum();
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
    parts.push(format!(
        "{} archive • {} unpacked",
        format_bytes(fw.file_size),
        format_bytes(unpacked)
    ));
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
                    text(format!("{} partitions", fw.partitions.len()))
                        .font(TextStyle::new(11.5, 480.0).mono().features("'tnum' 1"))
                        .color(k.c.text_faint)
                        .single_line(),
                ),
        )
        .child(
            row()
                .w_full()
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
}

fn partition_table(k: &Kit, fw: &FirmwarePackage, selected_idx: usize) -> El {
    let header = row()
        .w_full()
        .pl(20.0)
        .pr(18.0)
        .py(11.0)
        .fill(k.c.layer_02)
        .items_center()
        .gap(16.0)
        .child(el().w(240.0).child(section_heading(k, "PARTITION")))
        .child(el().w(124.0).child(section_heading(k, "ROLE")))
        .child(
            row()
                .w(104.0)
                .justify_end()
                .child(section_heading(k, "SIZE")),
        )
        .child(el().w(16.0))
        .child(el().grow(1.0).min_w(0.0).child(section_heading(k, "HEADER / MAGIC")));

    let last_idx = fw.partitions.len().saturating_sub(1);
    let mut rows = col().w_full();
    for (idx, part) in fw.partitions.iter().enumerate() {
        let is_selected = idx == selected_idx;
        let summary = partition_summary(part);

        // Accent indicator sits strictly on the 2px left edge only; bottom hairline stays muted.
        let part_row = row()
            .key(format!("part-row-{idx}"))
            .w_full()
            .px(18.0)
            .py(14.0)
            .items_center()
            .gap(16.0)
            .fill(if is_selected { k.c.pressed } else { Color::TRANSPARENT })
            .hover_fill(if is_selected { k.c.pressed } else { k.c.hover })
            .border_sides(
                [0.0, 0.0, 0.0, 2.0],
                if is_selected {
                    SAMSUNG_ACCENT
                } else {
                    Color::TRANSPARENT
                },
            )
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut State| s.select_partition(idx))
            .child(
                row().w(240.0).min_w(0.0).child(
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
                    .child(partition_role_badge_el(k, part.kind)),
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
                        .color(if is_selected { SAMSUNG_ACCENT } else { k.c.text_faint })
                        .single_line()
                        .elide_middle(),
                ),
            );

        rows = rows.child(part_row);
        if idx < last_idx {
            rows = rows.child(Divider::horizontal().build(k));
        }
    }

    // Bounded height so 6-row packages hug cleanly without a 350px empty void, while larger
    // firmware packages scroll smoothly.
    col()
        .key("partition-table")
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
                .max_h(360.0)
                .w_full()
                .scroll(ScrollSpec { stick_bottom: false })
                .child(rows),
        )
}

fn partition_summary(part: &PartitionInfo) -> String {
    if let Some(boot) = &part.boot_img {
        if let Some(ver) = boot.os_version_string.as_deref() {
            return format!(
                "{} v{} • {} • kernel {}",
                boot.magic,
                boot.header_version,
                ver,
                format_bytes(u64::from(boot.kernel_size))
            );
        }
        return format!(
            "{} v{} • kernel {}",
            boot.magic,
            boot.header_version,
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
        format_magic_hex_compact(&part.magic_hex)
    } else {
        "Raw image binary".to_string()
    }
}

fn detail_card(k: &Kit, fw: &FirmwarePackage, selected: Option<&PartitionInfo>) -> El {
    let Some(part) = selected else {
        return el();
    };

    let magic_val = if part.magic_hex.is_empty() {
        "—".to_string()
    } else {
        format_magic_bytes(&part.magic_hex)
    };
    let container_val = fw
        .archive_name
        .clone()
        .unwrap_or_else(|| fw.file_name.clone());

    let (parsed_val, col3_label, col3_val, r2_col1_label, r2_col1_val) =
        if let Some(boot) = &part.boot_img {
            let header_str = format!(
                "BootImg v{} • kernel {}",
                boot.header_version,
                format_bytes(u64::from(boot.kernel_size)),
            );
            let addr_str = format!(
                "kernel {} • page {} B",
                format_hex_addr(boot.kernel_addr),
                boot.page_size,
            );
            let ramdisk_tags_str = format!(
                "{} @ {} • tags {}",
                format_bytes(u64::from(boot.ramdisk_size)),
                format_hex_addr(boot.ramdisk_addr),
                format_hex_addr(boot.tags_addr),
            );
            (
                header_str,
                "ADDRESSING",
                addr_str,
                "RAMDISK & TAGS",
                ramdisk_tags_str,
            )
        } else if let Some(sparse) = &part.sparse {
            let header_str = format!(
                "Android Sparse v{}.{} • {} raw",
                sparse.major_version,
                sparse.minor_version,
                format_bytes(sparse.uncompressed_bytes),
            );
            let blocks_str = format!(
                "{} blocks • {} chunks",
                sparse.total_blks, sparse.total_chunks,
            );
            let blk_checksum = format!(
                "{} B • {}",
                sparse.blk_sz,
                format_hex_addr(sparse.image_checksum),
            );
            (
                header_str,
                "BLOCKS & CHUNKS",
                blocks_str,
                "BLOCK & CHECKSUM",
                blk_checksum,
            )
        } else if let Some(pit) = &part.pit {
            let header_str = format!("Samsung PIT • {} entries", pit.entry_count);
            let magic_str = format_hex_addr(pit.magic);
            let gang = if pit.gang_name.is_empty() {
                "—"
            } else {
                pit.gang_name.as_str()
            };
            let project = if pit.project_name.is_empty() {
                "—"
            } else {
                pit.project_name.as_str()
            };
            (
                header_str,
                "PIT MAGIC",
                magic_str,
                "GANG / PROJECT",
                format!("{gang} • {project}"),
            )
        } else {
            let build = fw.build_id.as_deref().unwrap_or("—");
            let csc = fw.csc.as_deref().unwrap_or("—");
            (
                format!("Raw {} binary image", part.kind),
                "BUILD / CSC",
                format!("{build} • {csc}"),
                "CONTAINER FORMAT",
                format!("{}", fw.format),
            )
        };

    let card_header = row()
        .w_full()
        .px(18.0)
        .py(11.0)
        .fill(k.c.layer_02)
        .items_center()
        .justify_between()
        .gap(12.0)
        .child(section_heading(k, "PARTITION DETAILS"))
        .child(
            row()
                .items_center()
                .gap(10.0)
                .child(
                    text(part.name.clone())
                        .font(TextStyle::new(11.5, 560.0).mono())
                        .color(k.c.text_base)
                        .single_line(),
                )
                .child(partition_role_badge_el(k, part.kind))
                .child(
                    text(format_bytes(part.size))
                        .font(TextStyle::new(11.5, 480.0).mono().features("'tnum' 1"))
                        .color(k.c.text_muted)
                        .single_line(),
                ),
        );

    let grid_row_1 = row()
        .w_full()
        .px(18.0)
        .py(15.0)
        .gap(20.0)
        .items_stretch()
        .child(detail_cell(k, "MAGIC BYTES", magic_val, true).grow(1.15))
        .child(Divider::vertical().build(k))
        .child(detail_cell(k, "PARSED HEADER", parsed_val, true).grow(1.0))
        .child(Divider::vertical().build(k))
        .child(detail_cell(k, col3_label, col3_val, true).grow(1.15));

    let grid_row_2 = row()
        .w_full()
        .px(18.0)
        .py(15.0)
        .gap(20.0)
        .items_stretch()
        .child(detail_cell(k, r2_col1_label, r2_col1_val, true).grow(1.15))
        .child(Divider::vertical().build(k))
        .child(detail_cell(k, "CONTAINER", container_val, true).grow(1.0))
        .child(Divider::vertical().build(k))
        .child(md5_detail_cell(k, &fw.md5_status).grow(1.15));

    col()
        .key("partition-detail-bar")
        .w_full()
        .fill(k.c.layer_01)
        .radius(k.radius.lg)
        .continuous_corners()
        .border(1.0, k.c.border_muted)
        .clip_rounded(k.radius.lg)
        .child(card_header)
        .child(Divider::horizontal().build(k))
        .child(grid_row_1)
        .child(Divider::horizontal().build(k))
        .child(grid_row_2)
}

fn md5_detail_cell(k: &Kit, status: &Md5Status) -> El {
    let (dot_color, hash_text, pill_label, pill_variant) = match status {
        Md5Status::Valid { expected, .. } => (
            k.c.success.fg,
            compact_md5_hash(expected),
            Some("Verified"),
            BadgeVariant::Success,
        ),
        Md5Status::Skipped { .. } => (
            k.c.warning.fg,
            "Verification skipped".to_string(),
            Some("Skipped"),
            BadgeVariant::Warning,
        ),
        Md5Status::Mismatch { expected, .. } => (
            k.c.danger.fg,
            compact_md5_hash(expected),
            Some("Mismatch"),
            BadgeVariant::Danger,
        ),
        Md5Status::NotPresent => (
            k.c.text_faint,
            "No MD5 trailer".to_string(),
            None,
            BadgeVariant::Neutral,
        ),
    };

    let mut value_row = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .child(status_dot(dot_color, 6.0))
        .child(
            text(hash_text)
                .min_w(0.0)
                .font(TextStyle::new(11.5, 480.0).mono().lh(17.0))
                .color(k.c.text_base)
                .single_line()
                .elide_middle(),
        );
    if let Some(lbl) = pill_label {
        value_row = value_row.child(Badge::new(lbl).variant(pill_variant).build(k));
    }

    col()
        .gap(3.0)
        .min_w(0.0)
        .clip_x()
        .child(section_heading(k, "ARCHIVE MD5"))
        .child(value_row)
}

fn compact_md5_hash(hash: &str) -> String {
    if hash.len() > 16 {
        format!("{}…{}", &hash[..8], &hash[hash.len() - 6..])
    } else {
        hash.to_string()
    }
}

fn image_layout_card(k: &Kit, fw: &FirmwarePackage, selected_idx: usize) -> El {
    let total_bytes: u64 = fw.partitions.iter().map(|p| p.size).sum();
    let total_f = total_bytes.max(1) as f32;

    let mut bar = row()
        .w_full()
        .h(18.0)
        .gap(2.0)
        .radius(4.0)
        .clip_rounded(4.0)
        .fill(k.c.bg_deep);

    let mut legend = row()
        .w_full()
        .items_center()
        .gap(16.0)
        .flex_wrap();

    for (idx, part) in fw.partitions.iter().enumerate() {
        let is_selected = idx == selected_idx;
        let seg_color = partition_segment_color(part.kind, is_selected);
        let pct = (part.size as f32 / total_f) * 100.0;
        // Blend true ratio with a small floor so tiny bootloader/param images remain visually distinct & clickable.
        let visual_weight = (part.size as f32 / total_f).max(0.025);

        bar = bar.child(
            el().key(format!("map-seg-{idx}"))
                .grow(visual_weight)
                .min_w(8.0)
                .h_full()
                .fill(seg_color)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut State| s.select_partition(idx)),
        );

        let (role_name, _) = partition_role_badge(part.kind);
        let pct_label = if pct < 0.1 && part.size > 0 {
            "<0.1%".to_string()
        } else {
            format!("{pct:.1}%")
        };
        legend = legend.child(
            row()
                .key(format!("map-leg-{idx}"))
                .items_center()
                .gap(6.0)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut State| s.select_partition(idx))
                .child(el().size(8.0, 8.0).radius(2.0).fill(seg_color))
                .child(
                    text(part.name.clone())
                        .font(TextStyle::new(11.0, if is_selected { 620.0 } else { 460.0 }).mono())
                        .color(if is_selected {
                            k.c.text_base
                        } else {
                            k.c.text_muted
                        })
                        .single_line(),
                )
                .child(
                    text(format!("{pct_label} ({role_name})"))
                        .font(TextStyle::new(10.5, 450.0).mono().features("'tnum' 1"))
                        .color(if is_selected {
                            SAMSUNG_ACCENT
                        } else {
                            k.c.text_faint
                        })
                        .single_line(),
                ),
        );
    }

    let header = row()
        .w_full()
        .px(18.0)
        .py(11.0)
        .fill(k.c.layer_02)
        .items_center()
        .justify_between()
        .gap(12.0)
        .child(section_heading(k, "IMAGE LAYOUT"))
        .child(
            text(format!(
                "{} unpacked • {} partitions",
                format_bytes(total_bytes),
                fw.partitions.len()
            ))
            .font(TextStyle::new(11.5, 480.0).mono().features("'tnum' 1"))
            .color(k.c.text_faint)
            .single_line(),
        );

    col()
        .key("image-layout-card")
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
                .w_full()
                .px(18.0)
                .py(14.0)
                .gap(12.0)
                .child(bar)
                .child(legend),
        )
}
