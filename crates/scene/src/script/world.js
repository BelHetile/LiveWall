function world(host) {
  const SCENE = [
    "zoom", "clearcolor", "ambientcolor", "skylightcolor", "bloom", "bloomstrength", "bloomthreshold", "bloomtint",
    "cameraparallax", "cameraparallaxamount", "cameraparallaxdelay", "cameraparallaxmouseinfluence", "camerashake",
    "camerashakeamplitude", "camerashakeroughness", "camerashakespeed",
  ];
  const LAYER = [
    "name", "visible", "origin", "scale", "alpha", "color", "brightness", "parallaxDepth", "alignment", "size", "text",
    "pointsize", "font", "horizontalalign", "verticalalign", "volume", "intensity", "radius",
  ];
  const PARTICLE = ["alpha", "size", "count", "speed", "lifetime", "rate", "colorn", "brightness"];
  const POINTS = Array.from({ length: 8 }, (_, index) => `controlpoint${index}`);

  const units = [];
  const layers = new Map();
  const timers = new Set();
  const buffers = [];
  const inside = new Set();
  const state = { step: 0, clock: 0, day: 0, screen: new Vec2(0), place: new Vec3(0), spot: new Vec2(0), down: false };
  let current = null;
  let moves = [];
  let held = null;

  const dress = value => (Array.isArray(value) ? new [, , Vec2, Vec3, Vec4][value.length](...value) : value);
  const raw = value => (value instanceof Vector ? AXES.filter(axis => axis in value).map(axis => value[axis]) : value);
  const written = (name, value) => (name === "text" ? String(value) : raw(value));
  const quiet = () => {};
  const degrees = angles => angles.each(angle => Math.round(angle * DEGREES * 1e4) / 1e4);

  function access(target, names, read, write) {
    for (const name of names) {
      Object.defineProperty(target, name, {
        get() { return read(this, name); },
        set(value) { write(this, name, value); },
        enumerable: true,
        configurable: true,
      });
    }
  }

  class Playback {
    constructor(read, write, notes = {}) {
      Object.assign(this, { read, write, notes });
    }

    get rate() { return this.read("rate") ?? 1; }
    set rate(value) { this.write("rate", value); }
    get fps() { return this.notes.fps ?? 30; }
    get frameCount() { return this.notes.frames ?? 0; }
    get duration() { return this.fps > 0 ? this.frameCount / this.fps : 0; }
    get name() { return this.notes.name ?? ""; }
    play() { this.write("playing", true); }
    pause() { this.write("playing", false); }

    stop() {
      this.write("playing", false);
      this.write("seconds", 0);
    }

    isPlaying() { return this.read("playing") ?? false; }
    getFrame() { return Math.floor((this.read("seconds") ?? 0) * this.fps); }
    setFrame(frame) { this.write("seconds", frame / this.fps); }
    getCurrentTime() { return this.read("seconds") ?? 0; }
    setCurrentTime(seconds) { this.write("seconds", seconds); }
    addEndedCallback() {}
    join() {}
  }

  function timeline(track) {
    if (track < 0) return null;
    const [fps, frames, name] = host.track(track);
    return new Playback(key => host.playback(track, key), (key, value) => host.setPlayback(track, key, value), { fps, frames, name });
  }

  class Motion extends Playback {
    constructor(layer, index) {
      const [fps, frames] = host.reel(layer, index);
      super(key => host.motion(layer, index, key), (key, value) => host.setMotion(layer, index, key, value), { fps, frames });
    }

    get name() { return this.read("name"); }
    getAnimation() { return null; }
  }

  access(Motion.prototype, ["blend", "visible", "additive"], (own, key) => own.read(key), (own, key, value) => own.write(key, value));

  function material(layer, effect, pass) {
    const extra = {
      getAnimation: name => timeline(host.findTrack(layer, effect, name ?? current?.field ?? "")),
    };
    return new Proxy(extra, {
      get: (target, name) => (typeof name !== "string" || name in target ? target[name] : dress(host.constant(layer, effect, pass, name))),
      set: (_, name, value) => {
        host.setConstant(layer, effect, pass, name, raw(value));
        return true;
      },
    });
  }

  class Effect {
    constructor(layer, index) {
      Object.defineProperties(this, { layer: { value: layer }, index: { value: index } });
    }

    get name() { return host.effectName(this.layer, this.index); }
    get visible() { return host.effect(this.layer, this.index); }
    set visible(value) { host.setEffect(this.layer, this.index, Boolean(value)); }
    getMaterialCount() { return host.passes(this.layer, this.index); }
    getMaterial(index) { return material(this.layer, this.index, Number(index) || 0); }
    getAnimation(name) { return timeline(host.findTrack(this.layer, this.index, name ?? current?.field ?? "")); }
    executeMaterialFunction() {}

    setMaterialProperty(name, value) {
      for (let pass = 0; pass < this.getMaterialCount(); pass++) host.setConstant(this.layer, this.index, pass, name, raw(value));
    }
  }

  class Particles {
    constructor(layer) {
      Object.defineProperty(this, "layer", { value: layer });
    }

    getAnimation(name) { return timeline(host.findTrack(this.layer, -1, name ?? current?.field ?? "")); }
  }

  access(
    Particles.prototype,
    PARTICLE.concat(POINTS),
    (own, name) => dress(host.particle(own.layer, name)),
    (own, name, value) => host.setParticle(own.layer, name, raw(value)),
  );

  class Layer {
    constructor(index) {
      Object.defineProperties(this, {
        index: { value: index },
        effects: { value: new Map() },
        motions: { value: new Map() },
        particles: { value: new Particles(index) },
      });
    }

    get angles() { return degrees(new Vec3(host.get(this.index, "angles") ?? 0)); }
    set angles(value) { host.set(this.index, "angles", raw(new Vec3(value).multiply(RADIANS))); }
    get instance() { return this.particles; }
    get id() { return host.identity(this.index); }
    get solid() { return true; }
    set solid(_) {}
    getEffectCount() { return host.effectCount(this.index); }

    getEffect(name) {
      const index = host.findEffect(this.index, name);
      if (index < 0) return null;
      if (!this.effects.has(index)) this.effects.set(index, new Effect(this.index, index));
      return this.effects.get(index);
    }

    getAnimationLayerCount() { return host.motionCount(this.index); }

    getAnimationLayer(name) {
      const index = host.findMotion(this.index, name);
      if (index < 0) return null;
      if (!this.motions.has(index)) this.motions.set(index, new Motion(this.index, index));
      return this.motions.get(index);
    }

    createAnimationLayer(name, config = {}) {
      const index = host.addMotion(this.index, String(name), JSON.stringify(config));
      return index < 0 ? null : this.getAnimationLayer(index);
    }

    playSingleAnimation(name, config) { return this.createAnimationLayer(name, config); }
    destroyAnimationLayer() { return false; }

    getTextureAnimation() {
      const [fps, frames] = host.reel(this.index, -1);
      return new Playback(key => host.motion(this.index, -1, key), (key, value) => host.setMotion(this.index, -1, key, value), { fps, frames });
    }

    getVideoTexture() { return this.getTextureAnimation(); }
    getAnimation(name) { return timeline(host.findTrack(this.index, -1, name ?? current?.field ?? "")); }
    getParent() { return layerAt(host.parent(this.index)); }
    getChildren() { return host.children(this.index).map(layerAt); }

    setParent(parent, ...rest) {
      const attachment = typeof rest[0] === "string" ? rest[0] : "";
      host.setParent(this.index, parent === undefined || parent === null ? -1 : find(parent), attachment);
    }

    getTransformMatrix() {
      const own = Mat4.compose(this.origin, this.angles, this.scale);
      const parent = this.getParent();
      return parent === null ? own : parent.getTransformMatrix().multiply(own);
    }

    getAttachmentIndex() { return -1; }
    getAttachmentMatrix() { return this.getTransformMatrix(); }
    getAttachmentOrigin() { return this.getTransformMatrix().translation(); }
    getAttachmentAngles() { return this.getTransformMatrix().extractEuler(); }

    rotateObjectSpace(angles) {
      const turned = Mat4.fromEuler(this.angles).multiply(Mat4.fromEuler(new Vec3(angles).multiply(DEGREES)));
      this.angles = turned.extractEuler();
    }

    lookAt(center, up = new Vec3(0, 1, 0)) {
      this.angles = Mat4.lookAt(this.origin, center, up).inverse().extractEuler();
    }

    play() { host.set(this.index, "playing", true); }
    pause() { host.set(this.index, "playing", false); }
    stop() { host.set(this.index, "playing", false); }
    isPlaying() { return host.get(this.index, "playing") ?? false; }
    emitParticles() {}
    getBoneCount() { return host.bones(this.index); }
    getBoneIndex(name) { return host.findBone(this.index, name ?? -1); }
    getBoneParentIndex(name) { return host.boneParent(this.index, this.getBoneIndex(name)); }
    getBoneTransform(name) { return new Mat4(host.bone(this.index, this.getBoneIndex(name), false)); }
    setBoneTransform(name, matrix) { host.setBone(this.index, this.getBoneIndex(name), false, matrix.m); }
    getLocalBoneTransform(name) { return new Mat4(host.bone(this.index, this.getBoneIndex(name), true)); }
    setLocalBoneTransform(name, matrix) { host.setBone(this.index, this.getBoneIndex(name), true, matrix.m); }
    getLocalBoneOrigin(name) { return this.getLocalBoneTransform(name).translation(); }
    getLocalBoneAngles(name) { return this.getLocalBoneTransform(name).extractEuler().multiply(RADIANS); }

    setLocalBoneOrigin(name, place) {
      const matrix = this.getLocalBoneTransform(name);
      [matrix.m[12], matrix.m[13], matrix.m[14]] = [place.x, place.y, place.z ?? 0];
      this.setLocalBoneTransform(name, matrix);
    }

    setLocalBoneAngles(name, angles) {
      const matrix = this.getLocalBoneTransform(name);
      const length = side => Math.hypot(matrix.m[side], matrix.m[side + 1], matrix.m[side + 2]);
      const size = new Vec3(length(0), length(4), length(8));
      this.setLocalBoneTransform(name, Mat4.compose(matrix.translation(), new Vec3(angles).multiply(DEGREES), size));
    }

    applyBonePhysicsImpulse(name, along, spin) {
      const only = this.getBoneIndex(name);
      const list = name === undefined ? Array.from({ length: this.getBoneCount() }, (_, bone) => bone) : [only];
      for (const bone of list) host.pushBone(this.index, bone, raw(new Vec3(along ?? 0)), raw(new Vec3(spin ?? 0)));
    }

    resetBonePhysicsSimulation(name) {
      const only = this.getBoneIndex(name);
      const list = name === undefined ? Array.from({ length: this.getBoneCount() }, (_, bone) => bone) : [only];
      for (const bone of list) host.resetBone(this.index, bone);
    }
    toJSON() { return { name: this.name, origin: this.origin, angles: this.angles, scale: this.scale }; }
  }

  access(
    Layer.prototype,
    LAYER,
    (own, name) => dress(host.get(own.index, name)),
    (own, name, value) => host.set(own.index, name, written(name, value)),
  );

  function layerAt(index) {
    if (index === undefined || index === null || index < 0) return null;
    if (!layers.has(index)) layers.set(index, new Layer(index));
    return layers.get(index);
  }

  function find(target) {
    if (target instanceof Layer) return target.index;
    return typeof target === "number" ? host.nth(target) : host.find(String(target));
  }

  function placed(index) {
    if (index === "before" || index === "after") {
      const own = current === null || current.layer === null ? -1 : host.place(current.layer.index);
      return own < 0 ? undefined : own + (index === "after" ? 1 : 0);
    }
    return typeof index === "number" ? index : Infinity;
  }

  const thisScene = {
    getLayer: name => layerAt(find(name)),
    getLayerByID: id => layerAt(host.known(Number(id))),
    getLayerCount: () => host.count(),
    enumerateLayers: () => Array.from({ length: host.count() }, (_, index) => layerAt(host.nth(index))),
    getLayerIndex: layer => host.place(find(layer)),
    sortLayer: (layer, index) => host.sort(find(layer), index),
    destroyLayer(layer) {
      const index = find(layer);
      if (!host.destroy(index)) return false;
      layers.delete(index);
      moves = moves.filter(move => move.unit?.layer?.index !== index);
      for (let i = buffers.length - 1; i >= 0; i--) {
        if (buffers[i].unit?.layer?.index === index) buffers.splice(i, 1);
      }
      host.listen(buffers.length > 0);
      inside.delete(index);
      held?.delete(index);
      for (const timer of timers) if (timer.unit?.layer?.index === index) timers.delete(timer);
      for (const unit of units) if (unit.layer?.index === index) unit.retired = true;
      return true;
    },
    getInitialLayerConfig: layer => find(layer) < 0 ? null : JSON.parse(JSON.stringify(layerAt(find(layer)))),
    getActiveCamera: () => null,
    setActiveCamera: () => false,
    getCameraTransforms: () => ({ eye: new Vec3(0, 0, 1), center: new Vec3(0), up: new Vec3(0, 1, 0), zoom: thisScene.zoom }),

    getAnimation(name) {
      return timeline(host.findTrack(-1, -1, name));
    },

    setCameraTransforms({ zoom }) {
      if (typeof zoom === "number") thisScene.zoom = zoom;
      return true;
    },

    createLayer(config = "models/util/solidlayer.json", index = undefined) {
      const note = typeof config === "object" ? { ...JSON.parse(JSON.stringify(config)) } : String(config);
      if (typeof note === "object" && config.angles !== undefined) note.angles = new Vec3(config.angles).multiply(RADIANS).toString();
      const place = placed(index);
      const workshop = String(current?.exports.__workshopId ?? "");
      const made = place === undefined ? -1 : host.create(JSON.stringify(note), workshop);
      if (made >= 0 && place !== Infinity) host.sort(made, place);
      return layerAt(made);
    },

    duplicateLayer(layer) {
      const made = host.duplicate(find(layer));
      return layerAt(made);
    },
  };

  access(thisScene, SCENE, (_, name) => dress(host.general(name)), (_, name, value) => host.setGeneral(name, raw(value)));

  const input = {
    get cursorWorldPosition() { return state.place.copy(); },
    get cursorScreenPosition() { return state.spot.copy(); },
    get cursorLeftDown() { return state.down; },
  };

  function later(work, delay, repeat) {
    if (typeof work !== "function") return null;
    const timer = { work, unit: current, due: state.clock + delay / 1000, every: repeat ? delay / 1000 : 0 };
    timers.add(timer);
    return () => timers.delete(timer);
  }

  const EASING = {
    linear: amount => amount,
    easeIn: amount => amount * amount,
    easeOut: amount => amount * (2 - amount),
    easeInOut: amount => (amount < 0.5 ? 2 * amount * amount : 1 - 2 * (1 - amount) * (1 - amount)),
  };

  function between(from, to, amount) {
    return typeof from === "number" ? from + (to - from) * amount : from.mix(to, amount);
  }

  const keep = value => (value instanceof Vector ? value.copy() : value);

  const engine = {
    AUDIO_RESOLUTION_16: 16,
    AUDIO_RESOLUTION_32: 32,
    AUDIO_RESOLUTION_64: 64,
    userProperties: {},
    isRunningInEditor: () => false,
    isPortrait: () => state.screen.y > state.screen.x,
    isLandscape: () => state.screen.x >= state.screen.y,
    isDesktopDevice: () => true,
    isMobileDevice: () => false,
    isWallpaper: () => true,
    isScreensaver: () => false,
    isObjectValid: target => target !== null && target !== undefined && (!(target instanceof Layer) || host.place(target.index) >= 0),
    openUserShortcut: () => false,
    registerAsset: file => (typeof file === "string" ? file : null),
    setTimeout: (work, delay = 0) => later(work, Number(delay) || 0, false),
    setInterval: (work, delay) => (delay > 0 ? later(work, Number(delay), true) : null),
    get screenResolution() { return state.screen.copy(); },
    get canvasSize() { return new Vec2(...host.canvas()); },
    get timeOfDay() { return state.day; },
    get frametime() { return state.step; },
    get runtime() { return state.clock; },

    registerAudioBuffers(resolution = 16) {
      const size = [16, 32, 64].includes(resolution) ? resolution : 16;
      const made = { left: new Float32Array(size), right: new Float32Array(size), average: new Float32Array(size) };
      buffers.push({ ...made, unit: current });
      host.listen(true);
      return made;
    },

    animate(target, key, ...rest) {
      const options = rest.pop() ?? {};
      const to = keep(rest.pop());
      const from = keep(rest.pop());
      const direct = typeof target === "function";
      const delay = (options.delaymilliseconds ?? 0) / 1000 + (options.delayseconds ?? options.delay ?? 0);
      const move = {
        target,
        key,
        to,
        from,
        unit: current,
        read: direct ? target : () => target[key],
        write: direct ? key : value => { target[key] = value; },
        start: state.clock + delay,
        length: (options.milliseconds ?? 0) / 1000 + (options.seconds ?? options.duration ?? 0),
        ease: EASING[options.easing] ?? EASING.linear,
        finished: [options.onComplete].filter(Boolean),
        cancelled: options.onCancelled,
        live: true,
      };
      moves.filter(other => other.target === target && other.key === key).forEach(cancel);
      moves.push(move);
      const handle = () => cancel(move);
      handle.then = work => {
        move.finished.push(work);
        return handle;
      };
      if (from !== undefined && delay <= 0) move.write(keep(from));
      return handle;
    },
  };

  function cancel(move) {
    if (!move.live) return false;
    move.live = false;
    moves = moves.filter(other => other !== move);
    if (move.cancelled) run(move.unit, "animate", move.cancelled);
    return true;
  }

  const storage = {
    LOCATION_GLOBAL: "global",
    LOCATION_SCREEN: "screen",
    set: (key, value) => host.remember(String(key), JSON.stringify(value) ?? "null"),
    delete: key => host.forget(String(key)),
    clear: () => host.forget(""),

    get(key) {
      const text = host.recall(String(key));
      return text === undefined || text === null ? undefined : JSON.parse(text);
    },
  };

  const CASTS = {
    addSlider: Number,
    addCheckbox: value => value === true || value === 1 || value === "1" || value === "true",
    addText: String,
    addCombo: String,
    addColor: value => new Vec3(value),
  };

  function createScriptProperties() {
    const unit = current;
    const values = {};
    const builder = { finish: () => values };
    for (const [method, cast] of Object.entries(CASTS)) {
      builder[method] = note => {
        const given = unit?.given[note.name];
        const bound = typeof given === "object" && given !== null && !Array.isArray(given);
        const value = (bound ? given.value : given) ?? note.value ?? note.options?.[0]?.value ?? 0;
        values[note.name] = cast(value);
        if (bound && given.user !== undefined) {
          const user = typeof given.user === "object" ? given.user.name : given.user;
          unit.bound.push({ user, use: fresh => { values[note.name] = cast(fresh); } });
          if (user in engine.userProperties) values[note.name] = cast(engine.userProperties[user]);
        }
        return builder;
      };
    }
    return builder;
  }

  function run(unit, name, work, ...values) {
    const before = current;
    current = unit;
    try {
      return work(...values);
    } catch (error) {
      host.note(`${unit?.label ?? "scene"}: ${name}: ${error}`);
      return undefined;
    } finally {
      current = before;
    }
  }

  function call(unit, name, ...values) {
    if (unit.retired) return undefined;
    const work = unit.exports[name];
    return typeof work === "function" ? run(unit, name, work, ...values) : undefined;
  }

  const turned = unit => unit.field === "angles" && unit.effect < 0;

  function read(unit) {
    const value = dress(host.value(unit.driver));
    return turned(unit) && value instanceof Vector ? degrees(value) : value;
  }

  function give(unit, value) {
    if (value === undefined || value === null || Number.isNaN(value)) return;
    host.give(unit.driver, written(unit.field, turned(unit) ? new Vec3(value).multiply(RADIANS) : value));
  }

  function spread(name, ...values) {
    for (const unit of units) call(unit, name, ...values);
  }

  const event = values => Object.assign(Object.create(null), values);

  function begin(driver, label, [layer, effect, pass], field, given) {
    const own = layerAt(layer);
    const particle = effect === -2;
    let object = own;
    if (particle) object = own.particles;
    else if (effect >= 0) object = pass < 0 ? own.getEffect(effect) : material(layer, effect, pass);
    else if (own === null) object = thisScene;
    const unit = { driver, label, layer: own, object, effect, field, given: JSON.parse(given) ?? {}, bound: [], exports: {} };
    units.push(unit);
    current = unit;
  }

  function finish(exports) {
    if (exports !== undefined) units.at(-1).exports = exports;
    else units.pop();
    current = null;
  }

  function start(users) {
    renew(users, false);
    for (const unit of units) give(unit, call(unit, "init", read(unit)));
    spread("applyUserProperties", engine.userProperties);
    spread("applyGeneralSettings", { language: "en-us" });
    spread("mediaStatusChanged", event({ enabled: false }));
    spread("mediaPlaybackChanged", event({ state: MediaPlaybackEvent.PLAYBACK_STOPPED }));
    spread("mediaPropertiesChanged", event({
      title: "", artist: "", subTitle: "", albumTitle: "", albumArtist: "", genres: "", contentType: "",
    }));
    const dark = new Vec3(0);
    const light = new Vec3(1);
    spread("mediaThumbnailChanged", event({
      hasThumbnail: false, primaryColor: dark, secondaryColor: dark, tertiaryColor: dark, textColor: light, highContrastColor: light,
    }));
    for (const unit of units) {
      if (Object.keys(unit.exports).some(name => name.startsWith("cursor")) && unit.layer !== null) host.watch(unit.layer.index);
    }
  }

  function renew(users, tell = true) {
    const changed = {};
    for (const [name, value] of Object.entries(users)) changed[name] = dress(value);
    Object.assign(engine.userProperties, changed);
    for (const unit of units) unit.bound.filter(({ user }) => user in changed).forEach(({ user, use }) => use(changed[user]));
    if (tell) spread("applyUserProperties", changed);
  }

  function point(down, hits, moved) {
    const found = new Map();
    for (let index = 0; index < hits.length; index += 3) found.set(hits[index], new Vec3(hits[index + 1], hits[index + 2], 0));
    const pressed = down && !state.down;
    const released = !down && state.down;
    state.down = down;
    if (pressed) held = new Set(found.keys());
    for (const unit of units) {
      if (unit.layer === null) continue;
      const { index } = unit.layer;
      const place = found.get(index);
      const tell = name => call(unit, name, event({ worldPosition: state.place.copy(), localPosition: place ?? new Vec3(0) }));
      const was = inside.has(index);
      if (place !== undefined && !was) tell("cursorEnter");
      if (place === undefined && was) tell("cursorLeave");
      if (moved && (place !== undefined || held?.has(index))) tell("cursorMove");
      if (pressed && place !== undefined) tell("cursorDown");
      if (released && (place !== undefined || held?.has(index))) tell("cursorUp");
      if (released && place !== undefined && held?.has(index)) tell("cursorClick");
    }
    if (released) held = null;
    inside.clear();
    for (const index of found.keys()) inside.add(index);
  }

  function hear() {
    if (buffers.length === 0) return;
    const heard = host.heard();
    const half = heard.length / 2;
    for (const { left, right, average } of buffers) {
      const group = half / left.length;
      left.fill(0);
      right.fill(0);
      for (let index = 0; index < half; index++) {
        const band = Math.floor(index / group);
        left[band] = Math.max(left[band], heard[index]);
        right[band] = Math.max(right[band], heard[half + index]);
      }
      average.forEach((_, band) => { average[band] = (left[band] + right[band]) / 2; });
    }
  }

  function wake() {
    for (const timer of [...timers]) {
      if (timer.due > state.clock || !timers.has(timer)) continue;
      if (timer.every > 0) timer.due = Math.max(timer.due + timer.every, state.clock);
      else timers.delete(timer);
      run(timer.unit, "timer", timer.work);
    }
  }

  function glide() {
    for (const move of [...moves]) {
      if (!move.live || state.clock < move.start) continue;
      run(move.unit, "animate", () => {
        if (move.from === undefined) move.from = keep(move.read());
        const amount = move.length > 0 ? Math.min(1, (state.clock - move.start) / move.length) : 1;
        move.write(amount < 1 ? between(move.from, move.to, move.ease(amount)) : keep(move.to));
        if (amount < 1) return;
        move.live = false;
        moves = moves.filter(other => other !== move);
        move.finished.forEach(work => work());
      });
    }
  }

  function frame([step, clock, day, x, y, width, height, spotX, spotY, pressed], hits) {
    for (let i = units.length - 1; i >= 0; i--) if (units[i].retired) units.splice(i, 1);
    const moved = state.place.x !== x || state.place.y !== y;
    Object.assign(state, { step, clock, day, place: new Vec3(x, y, 0), spot: new Vec2(spotX, spotY) });
    if (state.screen.x !== width || state.screen.y !== height) {
      const first = state.screen.x === 0;
      state.screen = new Vec2(width, height);
      if (!first) spread("resizeScreen", state.screen.copy());
    }
    hear();
    point(pressed !== 0, hits, moved);
    wake();
    for (const unit of units) if (typeof unit.exports.update === "function") give(unit, call(unit, "update", read(unit)));
    glide();
  }

  const events = {
    MediaPlaybackEvent: { PLAYBACK_STOPPED: 0, PLAYBACK_PLAYING: 1, PLAYBACK_PAUSED: 2 },
    MediaPropertiesEvent: { CONTENT_TYPE_UNKNOWN: "", CONTENT_TYPE_MUSIC: "music", CONTENT_TYPE_VIDEO: "video", CONTENT_TYPE_IMAGE: "image" },
    AnimationEvent: { LIFECYCLE_ENTER: "enter", LIFECYCLE_EXIT: "exit" },
    IScene: { BEFORE: "before", AFTER: "after" },
    ISoundLayer: { PLAYBACK_LOOP: "loop", PLAYBACK_RANDOM: "random", PLAYBACK_SINGLE: "single" },
    IEngineAnimationOptions: { EASING_LINEAR: "linear", EASING_EASE_IN: "easeIn", EASING_EASE_OUT: "easeOut", EASING_EASE_IN_OUT: "easeInOut" },
  };

  Object.assign(globalThis, events, {
    thisScene,
    engine,
    input,
    createScriptProperties,
    shared: {},
    localStorage: storage,
    console: { log: quiet, info: quiet, warn: quiet, error: quiet },
  });
  Object.defineProperties(globalThis, {
    thisLayer: { get: () => current?.layer ?? null },
    thisObject: { get: () => current?.object ?? null },
  });

  return { begin, finish, start, renew, frame };
}
