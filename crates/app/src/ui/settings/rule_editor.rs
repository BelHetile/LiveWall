//! Native, on-demand editor for optional application pause rules.

use std::cell::RefCell;
use std::collections::BTreeMap;

use objc2::rc::Retained;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplicationActivationPolicy, NSButton, NSColor, NSLayoutAttribute, NSPopUpButton, NSStackView,
    NSUserInterfaceItemIdentification, NSView, NSWorkspace,
};
use objc2_core_foundation::CGRect;
use objc2_foundation::{NSObject, NSObjectProtocol, NSString};
use proto::Request;
use serde_json::{Value, json};

use crate::i18n::{text, trf};
use crate::model::{AppRule, RuleScope};
use crate::ui::widgets::{self, Weight};

const SCOPES: [(&str, RuleScope); 2] =
    [("While Running", RuleScope::Running), ("When Frontmost", RuleScope::Frontmost)];

fn change_rule(rules: &[AppRule], bundle: &str, scope: Option<RuleScope>) -> Vec<AppRule> {
    // Replace/remove this exact bundle, preserving every unrelated rule and its order.
    // A previous CLI configuration may contain duplicate scopes for the same app.
    let mut next = Vec::with_capacity(rules.len().saturating_add(1));
    let mut changed_bundle_seen = false;
    for rule in rules {
        if rule.bundle_id != bundle {
            next.push(rule.clone());
        } else if !changed_bundle_seen {
            if let Some(scope) = scope {
                next.push(AppRule { bundle_id: bundle.to_string(), scope });
            }
            changed_bundle_seen = true;
        }
    }
    if !changed_bundle_seen && let Some(scope) = scope {
        next.push(AppRule { bundle_id: bundle.to_string(), scope });
    }
    next
}

fn commit(bundle: String, scope: Option<RuleScope>) {
    // Read the latest state at dispatch rather than overwriting a stale UI snapshot.
    // A concurrent settings patch to any other application is retained.
    crate::ui::submit(move |app| {
        let rules = &app.settings().app_rules;
        let next = change_rule(rules, &bundle, scope);
        if next == *rules {
            return None;
        }
        Some(app.dispatch(&Request::SettingsSet { patch: json!({ "app_rules": next }) }))
    });
}

fn available_apps() -> BTreeMap<String, String> {
    if crate::staging_active() {
        return BTreeMap::new();
    }
    NSWorkspace::sharedWorkspace()
        .runningApplications()
        .to_vec()
        .into_iter()
        .filter(|app| app.activationPolicy() == NSApplicationActivationPolicy::Regular && !app.isTerminated())
        .filter_map(|app| {
            let bundle = app.bundleIdentifier()?.to_string();
            if bundle.is_empty() || bundle == crate::rules::SELF_BUNDLE_ID {
                return None;
            }
            let name = app.localizedName().map_or_else(|| bundle.clone(), |name| name.to_string());
            Some((bundle, name))
        })
        .collect()
}

fn scope_title(scope: RuleScope) -> &'static str {
    match scope {
        RuleScope::Running => "While Running",
        RuleScope::Frontmost => "When Frontmost",
    }
}

pub(super) struct Ivars {
    apps: Retained<NSPopUpButton>,
    scope: Retained<NSPopUpButton>,
    add: Retained<NSButton>,
    refresh: Retained<NSButton>,
    rows: Retained<NSStackView>,
    names: RefCell<BTreeMap<String, String>>,
    rules: RefCell<Option<Vec<AppRule>>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    pub(super) struct Editor;

    unsafe impl NSObjectProtocol for Editor {}

    impl Editor {
        #[unsafe(method(refreshRuleApps:))]
        fn refresh_action(&self, _sender: &NSButton) {
            self.refresh_apps();
        }

        #[unsafe(method(chooseRuleApp:))]
        fn choose_action(&self, _sender: &NSPopUpButton) {
            self.ivars().add.setEnabled(self.selected_app().is_some());
        }

        #[unsafe(method(addAppPauseRule:))]
        fn add_action(&self, _sender: &NSButton) {
            let Some(bundle) = self.selected_app() else { return };
            let Some(scope) = usize::try_from(self.ivars().scope.indexOfSelectedItem()).ok().and_then(|index| SCOPES.get(index)).map(|(_, scope)| *scope) else { return };
            commit(bundle, Some(scope));
        }

        #[unsafe(method(removeAppPauseRule:))]
        fn remove_action(&self, sender: &NSButton) {
            if let Some(bundle) = sender.identifier().map(|value| value.to_string()) {
                commit(bundle, None);
            }
        }
    }
);

impl Editor {
    pub(super) fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let apps = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), CGRect::ZERO, false);
        apps.widthAnchor().constraintEqualToConstant(190.0).setActive(true);
        let scope = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), CGRect::ZERO, false);
        for (title, _) in SCOPES {
            scope.addItemWithTitle(&widgets::ns(title));
        }
        let add = widgets::compact(mtm, "Add Rule", None, None);
        add.setEnabled(false);
        let refresh = widgets::compact(mtm, "Refresh", None, None);
        refresh.setToolTip(Some(&widgets::ns("Refresh Running Apps")));
        let rows = widgets::stack(mtm, &[], true, 0.0);
        rows.setAlignment(NSLayoutAttribute::Leading);
        let this = Self::alloc(mtm).set_ivars(Ivars {
            apps,
            scope,
            add,
            refresh,
            rows,
            names: RefCell::new(BTreeMap::new()),
            rules: RefCell::new(None),
        });
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        let ivars = this.ivars();
        unsafe {
            ivars.apps.setTarget(Some(&*this));
            ivars.apps.setAction(Some(sel!(chooseRuleApp:)));
            ivars.add.setTarget(Some(&*this));
            ivars.add.setAction(Some(sel!(addAppPauseRule:)));
            ivars.refresh.setTarget(Some(&*this));
            ivars.refresh.setAction(Some(sel!(refreshRuleApps:)));
        }
        ivars.apps.addItemWithTitle(&widgets::ns("Choose Running App…"));
        ivars.apps.setEnabled(false);
        this.render(&[]);
        this
    }

    pub(super) fn section(&self) -> Retained<NSView> {
        let mtm = self.mtm();
        let ivars = self.ivars();
        let choose = widgets::stack(mtm, &[&ivars.apps, &ivars.refresh], false, 8.0);
        let add = widgets::stack(mtm, &[&ivars.scope, &ivars.add], false, 8.0);
        super::form(
            mtm,
            "Application Rules",
            &[
                super::line(mtm, "Running App", None, &choose),
                super::line(mtm, "Pause Condition", Some("Adding an existing app changes its rule."), &add),
                widgets::view(&ivars.rows),
            ],
        )
    }

    fn selected_app(&self) -> Option<String> {
        let item = self.ivars().apps.selectedItem()?;
        Some(item.representedObject()?.downcast::<NSString>().ok()?.to_string())
    }

    /// Query apps only when explicitly refreshed or when Settings is opened.
    pub(super) fn refresh_apps(&self) {
        let old = self.selected_app();
        let apps = available_apps();
        let ivars = self.ivars();
        ivars.apps.removeAllItems();
        ivars.apps.addItemWithTitle(&widgets::ns("Choose Running App…"));
        let mut ordered: Vec<_> = apps.iter().collect();
        ordered.sort_by(|(a_id, a_name), (b_id, b_name)| {
            a_name.to_lowercase().cmp(&b_name.to_lowercase()).then(a_id.cmp(b_id))
        });
        for (bundle, name) in ordered {
            // Include the bundle ID so two apps with the same localized display
            // name never collapse into one popup item.
            ivars.apps.addItemWithTitle(&widgets::raw(&format!("{name} ({bundle})")));
            if let Some(item) = ivars.apps.lastItem() {
                unsafe { item.setRepresentedObject(Some(&widgets::raw(bundle))) };
                if old.as_deref() == Some(bundle.as_str()) {
                    ivars.apps.selectItem(Some(&item));
                }
            }
        }
        ivars.apps.setEnabled(!apps.is_empty());
        ivars.add.setEnabled(self.selected_app().is_some());
        if *ivars.names.borrow() != apps {
            ivars.names.replace(apps);
            if let Some(rules) = ivars.rules.borrow().as_ref() {
                self.render(rules);
            }
        }
    }

    pub(super) fn sync(&self, values: &Value) {
        let rules: Vec<AppRule> =
            values.get("app_rules").and_then(|value| serde_json::from_value(value.clone()).ok()).unwrap_or_default();
        if self.ivars().rules.borrow().as_ref() == Some(&rules) {
            return;
        }
        self.render(&rules);
        self.ivars().rules.replace(Some(rules));
    }

    fn render(&self, rules: &[AppRule]) {
        let mtm = self.mtm();
        let ivars = self.ivars();
        let rows = &ivars.rows;
        for view in rows.arrangedSubviews().to_vec() {
            rows.removeArrangedSubview(&view);
            view.removeFromSuperview();
        }
        if rules.is_empty() {
            let hint =
                widgets::label(mtm, "No application rules", 12.0, &Weight::Regular, &NSColor::secondaryLabelColor());
            let row = widgets::stack(mtm, &[&hint], false, 0.0);
            row.setEdgeInsets(widgets::insets(8.0, 12.0, 8.0, 12.0));
            row.heightAnchor().constraintGreaterThanOrEqualToConstant(42.0).setActive(true);
            row.setHuggingPriority_forOrientation(999.0, objc2_app_kit::NSLayoutConstraintOrientation::Vertical);
            rows.addArrangedSubview(&row);
            row.leadingAnchor().constraintEqualToAnchor(&rows.leadingAnchor()).setActive(true);
            row.trailingAnchor().constraintEqualToAnchor(&rows.trailingAnchor()).setActive(true);
            return;
        }
        let names = ivars.names.borrow();
        for rule in rules {
            let name = names.get(&rule.bundle_id).map_or(rule.bundle_id.as_str(), String::as_str);
            let title = widgets::raw_label(mtm, name, 13.0, &Weight::Medium, &NSColor::labelColor());
            title.setToolTip(Some(&widgets::raw(&rule.bundle_id)));
            let subtitle =
                widgets::raw_label(mtm, &rule.bundle_id, 10.0, &Weight::Regular, &NSColor::secondaryLabelColor());
            let label = widgets::stack(mtm, &[&title, &subtitle], true, 1.0);
            label.setAlignment(NSLayoutAttribute::Leading);
            let scope =
                widgets::label(mtm, scope_title(rule.scope), 12.0, &Weight::Regular, &NSColor::secondaryLabelColor());
            let remove = widgets::compact(mtm, "Remove", Some(sel!(removeAppPauseRule:)), Some(self));
            remove.setIdentifier(Some(&widgets::raw(&rule.bundle_id)));
            remove.setToolTip(Some(&widgets::raw(&trf("Remove rule for %@", &[text(name)]))));
            let row = widgets::stack(mtm, &[&label, &widgets::spacer(mtm), &scope, &remove], false, 8.0);
            row.setEdgeInsets(widgets::insets(6.0, 12.0, 6.0, 12.0));
            row.heightAnchor().constraintGreaterThanOrEqualToConstant(42.0).setActive(true);
            rows.addArrangedSubview(&row);
            row.leadingAnchor().constraintEqualToAnchor(&rows.leadingAnchor()).setActive(true);
            row.trailingAnchor().constraintEqualToAnchor(&rows.trailingAnchor()).setActive(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(bundle: &str, scope: RuleScope) -> AppRule {
        AppRule { bundle_id: bundle.to_string(), scope }
    }

    #[test]
    fn edits_exact_bundle_scope_without_overwriting_other_rules() {
        let original = vec![
            rule("com.example.One", RuleScope::Running),
            rule("com.example.Two", RuleScope::Frontmost),
            rule("com.example.One", RuleScope::Frontmost),
        ];
        let changed = change_rule(&original, "com.example.One", Some(RuleScope::Frontmost));
        assert_eq!(changed, vec![rule("com.example.One", RuleScope::Frontmost), original[1].clone()]);
        assert_eq!(change_rule(&changed, "com.example.One", None), vec![original[1].clone()]);
        assert_eq!(change_rule(&changed, "com.example.Unknown", None), changed);
        assert_eq!(change_rule(&changed, "com.example.One", Some(RuleScope::Frontmost)), changed);
    }

    #[test]
    fn app_selection_and_scope_are_independent() {
        let original = vec![rule("com.example.App", RuleScope::Running)];
        assert_eq!(
            change_rule(&original, "com.example.App.Helper", Some(RuleScope::Frontmost)),
            vec![original[0].clone(), rule("com.example.App.Helper", RuleScope::Frontmost)]
        );
    }
}
