use scene::{document::Document, package, project::Project, puppet::Puppet, texture::Texture};

#[test]
fn seeded_bounded_edits_to_local_formats() {
    let seed = std::env::var("LIVEWALL_QA_SEED").map_or(0x14e2_1835_u32, |s| s.parse().expect("u32 seed"));
    eprintln!("LIVEWALL_QA_SEED={seed}");
    let mut state = seed;
    let project = br#"{"type":"scene","file":"scene.json","title":"Simple","general":{"properties":{}}}"#;
    let packed = package::pack(&[("project.json", project)]).unwrap();
    assert!(Project::parse(project).is_some());
    assert_eq!(package::Package::parse(packed.clone()).unwrap().get("project.json").unwrap(), project);
    for step in 0..128 {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let index = usize::try_from(state).unwrap();
        let end = index % (packed.len() + 1);
        let _package = package::Package::parse(packed[..end].to_vec());
        let mut input = project.to_vec();
        let at = index % input.len();
        match step % 4 {
            0 => input.truncate(at),
            1 => input[at] ^= 1,
            2 => input.extend_from_slice(&project[..at]),
            _ => {}
        }
        let _project = Project::parse(&input);
        if let Ok(value) = serde_json::from_slice(&input) {
            let _doc = Document::parse(&value);
        }
        let short = &input[..input.len().min(64)];
        let _texture = Texture::parse(short);
        let _model = Puppet::parse(short);
    }
}

#[test]
fn seeded_small_shader_and_condition_expressions() {
    use scene::shader::{Source, translate};
    let mut state = std::env::var("LIVEWALL_QA_SEED").map_or(0x9514_af32_u32, |s| s.parse().expect("u32 seed"));
    eprintln!("LIVEWALL_QA_SEED={state}");
    for step in 0..24 {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let value = state % 9 + 1;
        let vertex = "attribute vec3 a_Position; void main(){gl_Position=vec4(a_Position,1.0);}";
        let fragment = format!("void main(){{float v=({value}.0 + 1.0) / 10.0;gl_FragColor=vec4(v,v,v,1.0);}}");
        let source = Source { name: "generated", vertex, fragment: &fragment };
        assert!(translate(&source, &std::collections::BTreeMap::new(), &|_| None).is_ok(), "case {step}");
        let project = serde_json::json!({"type":"web", "file":"index.html", "general":{"properties":{
            "number":{"type":"slider","value":value, "min":0, "max":10},
            "extra":{"type":"bool","value":true, "condition":"number.value > 4"}
        }}});
        let p = Project::parse(&serde_json::to_vec(&project).unwrap()).unwrap();
        assert_eq!(p.shown(&std::collections::BTreeMap::new()).iter().any(|prop| prop.name == "extra"), value > 4);
    }
}
