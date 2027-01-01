use std::cell::RefCell;
use std::path::Path;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{
    NSAccessibility, NSBox, NSBoxType, NSButton, NSClickGestureRecognizer, NSColor, NSColorWell,
    NSColorWellStyle, NSControlSize, NSFont, NSLayoutConstraintOrientation, NSLineBreakMode,
    NSPopUpButton, NSTextField, NSUserInterfaceLayoutOrientation, NSView,
};
use objc2_core_foundation::{CGFloat, CGRect};
use proto::{PropertyControl, PropertyOption, PropertyReport};

use crate::i18n::tr;
use crate::ui::view::Item;
use crate::ui::{controls, layout, ns};

use super::super::{font, label};
use super::choose::Pick;
use super::rows::{
    group_button, image_button, link_text, reset_button, slider_row, tag_of, wire, wrapping,
};
use super::{Group, LABEL_WIDTH, PropertyPanel, Row, RowControl, number_value};

const CHECKBOX_LABEL_WIDTH: CGFloat = 220.0;
const TEXT_WIDTH: CGFloat = 250.0;

type Built = (Retained<NSView>, RowControl);

struct RowBuilder<'a> {
    mtm: MainThreadMarker,
    target: &'a AnyObject,
    tag: isize,
    report: &'a PropertyReport,
    reset: Retained<NSButton>,
}

impl RowBuilder<'_> {
    fn build(&self, item_dir: &Path) -> Option<Built> {
        return match &self.report.control {
            PropertyControl::Bool => Some(self.checkbox()),
            PropertyControl::Slider { .. } => self.slider(),
            PropertyControl::Combo { options } => Some(self.combo(options)),
            PropertyControl::Color => Some(self.color()),
            PropertyControl::TextInput => Some(self.text_input()),
            PropertyControl::File { file_type } => {
                Some(self.chooser(Pick::File(file_type.clone())))
            }
            PropertyControl::SceneTexture { .. } => Some(self.chooser(Pick::Texture)),
            PropertyControl::Directory { .. } => Some(self.chooser(Pick::Folder)),
            PropertyControl::Title => Some(self.title()),
            PropertyControl::Text { style } => Some(self.text(style.as_deref())),
            PropertyControl::Divider { .. } => Some(self.divider()),
            PropertyControl::Image { path, .. } => self.image(item_dir, path.as_deref()),
            PropertyControl::Group { .. }
            | PropertyControl::GroupEnd
            | PropertyControl::Unsupported => None,
        };
    }

    fn labeled(&self, control: &NSView) -> Retained<NSView> {
        let name = self.name(LABEL_WIDTH);
        layout::fixed_width(&name, LABEL_WIDTH);
        control.setAccessibilityLabel(Some(&ns(&self.report.title)));
        return self.line(&[&name, control, &self.reset]);
    }

    fn name(&self, width: CGFloat) -> Retained<NSTextField> {
        let name = wrapping(self.mtm, &self.report.title, width);
        link_text(&name, self.report, &NSColor::secondaryLabelColor());
        return name;
    }

    fn line(&self, views: &[&NSView]) -> Retained<NSView> {
        let row = controls::stack(
            self.mtm,
            views,
            NSUserInterfaceLayoutOrientation::Horizontal,
        );
        row.setSpacing(6.0);
        return controls::view(&row);
    }

    fn checkbox(&self) -> Built {
        let button = unsafe {
            NSButton::checkboxWithTitle_target_action(
                &ns(""),
                Some(self.target),
                Some(sel!(propertyBool:)),
                self.mtm,
            )
        };
        button.setTag(self.tag);
        button.setControlSize(NSControlSize::Small);
        button.setAccessibilityLabel(Some(&ns(&self.report.title)));
        let name = self.name(CHECKBOX_LABEL_WIDTH);
        name.setContentHuggingPriority_forOrientation(
            1.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        if self.report.links.is_empty() {
            name.setSelectable(false);
            let click = unsafe {
                NSClickGestureRecognizer::initWithTarget_action(
                    NSClickGestureRecognizer::alloc(self.mtm),
                    Some(&button),
                    Some(sel!(performClick:)),
                )
            };
            name.addGestureRecognizer(&click);
        }
        return (
            self.line(&[&button, &name, &self.reset]),
            RowControl::Bool(button),
        );
    }

    fn slider(&self) -> Option<Built> {
        let PropertyControl::Slider {
            min,
            max,
            step,
            precision,
            ..
        } = self.report.control
        else {
            return None;
        };
        let value = number_value(self.report).unwrap_or(min);
        let (view, slider, field) =
            slider_row(self.mtm, self.target, self.tag, value, min, max, precision);
        return Some((
            self.labeled(&view),
            RowControl::Slider {
                slider,
                field,
                min,
                max,
                step,
                precision,
            },
        ));
    }

    fn combo(&self, options: &[PropertyOption]) -> Built {
        let popup = NSPopUpButton::initWithFrame_pullsDown(
            NSPopUpButton::alloc(self.mtm),
            CGRect::ZERO,
            false,
        );
        popup.setControlSize(NSControlSize::Small);
        stretch(&popup);
        for option in options {
            popup.addItemWithTitle(&ns(&option.label));
        }
        popup.setTag(self.tag);
        wire(&popup, self.target, sel!(propertyCombo:));
        let options = options.iter().map(|option| option.value.clone()).collect();
        return (self.labeled(&popup), RowControl::Combo { popup, options });
    }

    fn color(&self) -> Built {
        let well = NSColorWell::colorWellWithStyle(NSColorWellStyle::Default, self.mtm);
        well.setTag(self.tag);
        wire(&well, self.target, sel!(propertyColor:));
        well.setContentHuggingPriority_forOrientation(
            750.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        layout::fixed_width(&well, 44.0);
        return (self.labeled(&well), RowControl::Color(well));
    }

    fn text_input(&self) -> Built {
        let field = NSTextField::textFieldWithString(&ns(""), self.mtm);
        field.setControlSize(NSControlSize::Small);
        field.setTag(self.tag);
        wire(&field, self.target, sel!(propertyText:));
        stretch(&field);
        return (self.labeled(&field), RowControl::TextInput(field));
    }

    fn chooser(&self, pick: Pick) -> Built {
        let field = label(
            self.mtm,
            "",
            &font(NSFont::smallSystemFontSize()),
            &NSColor::secondaryLabelColor(),
        );
        field.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
        field.setContentCompressionResistancePriority_forOrientation(
            250.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        let button = unsafe {
            NSButton::buttonWithTitle_target_action(
                &ns(&tr("Choose…")),
                Some(self.target),
                Some(sel!(propertyChoose:)),
                self.mtm,
            )
        };
        button.setControlSize(NSControlSize::Small);
        button.setTag(self.tag);
        let stack = controls::stack(
            self.mtm,
            &[&field, &button],
            NSUserInterfaceLayoutOrientation::Horizontal,
        );
        stack.setSpacing(6.0);
        stack.setContentHuggingPriority_forOrientation(
            1.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        return (self.labeled(&stack), RowControl::Choose { field, pick });
    }

    fn title(&self) -> Built {
        let view = wrapping(self.mtm, &self.report.title, TEXT_WIDTH);
        view.setFont(Some(
            &NSFont::boldSystemFontOfSize(NSFont::systemFontSize()),
        ));
        link_text(&view, self.report, &NSColor::labelColor());
        return (controls::view(&view), RowControl::Static);
    }

    fn text(&self, style: Option<&str>) -> Built {
        let view = wrapping(self.mtm, &self.report.title, TEXT_WIDTH);
        let color = match style {
            Some("warning") => NSColor::systemOrangeColor(),
            Some("danger" | "error") => NSColor::systemRedColor(),
            _ => NSColor::secondaryLabelColor(),
        };
        link_text(&view, self.report, &color);
        return (controls::view(&view), RowControl::Static);
    }

    fn image(&self, item_dir: &Path, path: Option<&str>) -> Option<Built> {
        let image = image_button(self.mtm, &item_dir.join(path?))?;
        image.setTag(self.tag);
        if let Some(link) = self.report.links.first() {
            wire(&image, self.target, sel!(propertyLink:));
            image.setToolTip(Some(&ns(&link.url)));
            image.setAccessibilityLabel(Some(&ns(&link.url)));
        } else {
            image.setRefusesFirstResponder(true);
        }
        return Some((controls::view(&image), RowControl::Static));
    }

    fn divider(&self) -> Built {
        let line = NSBox::new(self.mtm);
        line.setBoxType(NSBoxType::Separator);
        return (controls::view(&line), RowControl::Static);
    }
}

fn stretch(view: &NSView) {
    view.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Horizontal);
    view.setContentCompressionResistancePriority_forOrientation(
        250.0,
        NSLayoutConstraintOrientation::Horizontal,
    );
}

impl PropertyPanel {
    pub(in super::super) fn build(
        mtm: MainThreadMarker,
        item: &Item,
        target: &AnyObject,
    ) -> Option<Self> {
        let item_dir = Path::new(&item.path);
        let mut rows: Vec<Row> = Vec::new();
        let mut groups: Vec<Group> = Vec::new();
        let mut open: Vec<bool> = Vec::new();
        let mut path: Vec<usize> = Vec::new();

        for report in &item.properties {
            let row_path = path.clone();
            let (container, control, reset) = match &report.control {
                PropertyControl::GroupEnd => {
                    path.pop();
                    continue;
                }
                PropertyControl::Group { open: is_open } => {
                    let index = groups.len();
                    let header = group_button(mtm, &report.title, index, target);
                    groups.push(Group {
                        parent: path.last().copied(),
                        condition: report.condition.clone(),
                    });
                    open.push(*is_open);
                    path.push(index);
                    let container = controls::view(&header);
                    (container, RowControl::Group { index, header }, None)
                }
                _ => {
                    let tag = tag_of(rows.len());
                    let reset = reset_button(mtm, target);
                    reset.setTag(tag);
                    let builder = RowBuilder {
                        mtm,
                        target,
                        tag,
                        report,
                        reset,
                    };
                    let Some((container, control)) = builder.build(item_dir) else {
                        continue;
                    };
                    (container, control, Some(builder.reset))
                }
            };
            rows.push(Row {
                name: report.name.clone(),
                condition: report.condition.clone(),
                path: row_path,
                container,
                control,
                reset,
            });
        }
        if rows.is_empty() {
            return None;
        }

        let body = controls::stack(mtm, &[], NSUserInterfaceLayoutOrientation::Vertical);
        body.setSpacing(8.0);
        for row in &rows {
            body.addArrangedSubview(&row.container);
            layout::pin_horizontal(&row.container, &body, 0.0);
        }
        let heading = label(
            mtm,
            &tr("Properties"),
            &NSFont::boldSystemFontOfSize(NSFont::smallSystemFontSize()),
            &NSColor::labelColor(),
        );
        heading.setContentHuggingPriority_forOrientation(
            1.0,
            NSLayoutConstraintOrientation::Horizontal,
        );
        let reset_all = unsafe {
            NSButton::buttonWithTitle_target_action(
                &ns(&tr("Reset All")),
                Some(target),
                Some(sel!(propertyResetAll:)),
                mtm,
            )
        };
        reset_all.setControlSize(NSControlSize::Small);
        let top = controls::stack(
            mtm,
            &[&heading, &reset_all],
            NSUserInterfaceLayoutOrientation::Horizontal,
        );
        let section = controls::stack(
            mtm,
            &[&top, &body],
            NSUserInterfaceLayoutOrientation::Vertical,
        );
        layout::pin_horizontal(&body, &section, 0.0);
        return Some(Self {
            section,
            rows,
            groups,
            open: RefCell::new(open),
            reset_all,
        });
    }
}
