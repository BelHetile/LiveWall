pub(crate) const PREAMBLE_JS: &str = include_str!("preamble.js");

pub(crate) fn wrap_scenescript_factory(source: &str) -> String {
    let mut body = String::with_capacity(source.len() + 256);

    for raw_line in split_module_statements(source).lines() {
        let trimmed = raw_line.trim_start();
        let indent = &raw_line[..raw_line.len() - trimmed.len()];

        if let Some(rest) = trimmed.strip_prefix("import ")
            && let Some(rewritten) = rewrite_import_statement(rest)
        {
            body.push_str(indent);
            body.push_str(&rewritten);
            body.push('\n');
            continue;
        }

        if let Some(list) = trimmed
            .strip_prefix("export")
            .and_then(|rest| rest.trim_start().strip_prefix('{'))
            && let Some((names, rest)) = list.split_once('}')
        {
            for name in names.split(',') {
                if let Some((local, exported)) = name.split_once(" as ") {
                    body.push_str(&format!("var {} = {};", exported.trim(), local.trim()));
                }
            }
            body.push_str(rest);
            body.push('\n');
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("export ") {
            let rest_trimmed = rest.trim_start();
            if rest_trimmed.starts_with("var ")
                || rest_trimmed.starts_with("async ")
                || rest_trimmed.starts_with("let ")
                || rest_trimmed.starts_with("const ")
                || rest_trimmed.starts_with("function ")
                || rest_trimmed.starts_with("function(")
                || rest_trimmed.starts_with("class ")
                || rest_trimmed.starts_with("default ")
            {
                let cleaned = rest_trimmed
                    .strip_prefix("default ")
                    .unwrap_or(rest_trimmed);
                body.push_str(indent);
                body.push_str(cleaned);
                body.push('\n');
                continue;
            }
        }

        body.push_str(raw_line);
        body.push('\n');
    }

    return format!(
        "(function(thisLayer, thisScene, thisObject, __propOverrides) {{\n\
         'use strict';\n\
         const createScriptProperties = function() {{ return globalThis.__createScriptPropertiesWithOverrides(__propOverrides); }};\n\
         {body}\n\
         if (typeof scriptProperties === 'object' && scriptProperties !== null && __propOverrides) {{\n\
             for (const __k in __propOverrides) {{\n\
                 if (Object.prototype.hasOwnProperty.call(__propOverrides, __k) && !Object.prototype.hasOwnProperty.call(scriptProperties, __k)) {{\n\
                     scriptProperties[__k] = __propOverrides[__k];\n\
                 }}\n\
             }}\n\
         }}\n\
         return {{\n\
             init: typeof init === 'function' ? init : null,\n\
             update: typeof update === 'function' ? update : null,\n\
             cursorDown: typeof cursorDown === 'function' ? cursorDown : null,\n\
             cursorUp: typeof cursorUp === 'function' ? cursorUp : null,\n\
             cursorClick: typeof cursorClick === 'function' ? cursorClick : null,\n\
             cursorMove: typeof cursorMove === 'function' ? cursorMove : null,\n\
             cursorEnter: typeof cursorEnter === 'function' ? cursorEnter : null,\n\
             cursorLeave: typeof cursorLeave === 'function' ? cursorLeave : null,\n\
             layer: thisLayer,\n\
             _hovered: false,\n\
             mediaPropertiesChanged: typeof mediaPropertiesChanged === 'function' ? mediaPropertiesChanged : null,\n\
             mediaThumbnailChanged: typeof mediaThumbnailChanged === 'function' ? mediaThumbnailChanged : null,\n\
             mediaPlaybackChanged: typeof mediaPlaybackChanged === 'function' ? mediaPlaybackChanged : null,\n\
             mediaTimelineChanged: typeof mediaTimelineChanged === 'function' ? mediaTimelineChanged : null,\n\
             mediaStatusChanged: typeof mediaStatusChanged === 'function' ? mediaStatusChanged : null,\n\
             applyUserProperties: typeof applyUserProperties === 'function' ? applyUserProperties : null,\n\
             resizeScreen: typeof resizeScreen === 'function' ? resizeScreen : null,\n\
             destroy: typeof destroy === 'function' ? destroy : null,\n\
             applyGeneralSettings: typeof applyGeneralSettings === 'function' ? applyGeneralSettings : null,\n\
             scriptProperties: (typeof scriptProperties === 'object' && scriptProperties !== null) ? scriptProperties : null,\n\
         }};\n\
         }})"
    );
}

fn split_module_statements(source: &str) -> String {
    const STARTS: [&str; 10] = [
        "export var ",
        "export let ",
        "export const ",
        "export async ",
        "export function ",
        "export class ",
        "export default ",
        "export {",
        "export{",
        "import ",
    ];
    let mut out = String::with_capacity(source.len());
    for (index, letter) in source.char_indices() {
        let rest = &source[index..];
        if matches!(letter, 'e' | 'i')
            && STARTS.iter().any(|start| rest.starts_with(start))
            && out.trim_end_matches([' ', '\t']).ends_with([';', '}', '/'])
        {
            out.push('\n');
        }
        out.push(letter);
    }
    return out;
}

fn rewrite_import_statement(rest: &str) -> Option<String> {
    let from_idx = rest.find(" from ")?;
    let spec = rest[..from_idx].trim();
    let module_part = rest[from_idx + 6..].trim().trim_end_matches(';').trim();
    let module_name = module_part.trim_matches(|c| c == '\'' || c == '"');

    if let Some(alias) = spec.strip_prefix("* as ") {
        let alias = alias.trim();
        return Some(format!(
            "const {alias} = globalThis.__WE_MODULES[{module_name:?}] || {{}};"
        ));
    }
    if spec.starts_with('{') && spec.ends_with('}') {
        return Some(format!(
            "const {spec} = globalThis.__WE_MODULES[{module_name:?}] || {{}};"
        ));
    }
    if !spec.is_empty() {
        return Some(format!(
            "const {spec} = globalThis.__WE_MODULES[{module_name:?}] || {{}};"
        ));
    }
    return None;
}
