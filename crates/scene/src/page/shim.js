// Runs before the scripts of a web wallpaper and gives them what Wallpaper Engine does.
(() => {
  "use strict";
  if (window.__livewall) return;

  const tell = note => window.webkit?.messageHandlers?.livewall?.postMessage(JSON.stringify(note));
  const guarded = (work, ...values) => {
    try {
      return work(...values);
    } catch (error) {
      console.error(error);
      return undefined;
    }
  };
  const define = (target, name, value) => Object.defineProperty(target, name, { value, writable: true, configurable: true });

  // Settings

  const settings = { users: {}, folders: {}, fps: 30, paused: false, known: false, loaded: false };
  let listener;
  let greeted = null;

  function say(name, ...values) {
    if (typeof listener?.[name] === "function") guarded(() => listener[name](...values));
  }

  // The page may name its listener before it has loaded, much later, or more than once.
  function greet() {
    if (!settings.known || !settings.loaded || !listener || greeted === listener) return;
    greeted = listener;
    say("applyGeneralProperties", { fps: settings.fps });
    say("applyUserProperties", structuredClone(settings.users));
    for (const [name, files] of Object.entries(settings.folders)) {
      if (files.length > 0) say("userDirectoryFilesAddedOrChanged", name, [...files]);
    }
    if (settings.paused) say("setPaused", true);
  }

  Object.defineProperty(window, "wallpaperPropertyListener", {
    configurable: true,
    enumerable: true,
    get: () => listener,
    set(value) {
      listener = value;
      setTimeout(greet, 0);
    },
  });

  function loaded() {
    if (settings.loaded) return;
    settings.loaded = true;
    greet();
    announce();
  }

  // After two frames the page has drawn itself. They come only while somebody can see it, but WebKit takes every new page
  // for one that is seen.
  function announce() {
    nextFrame?.(() => nextFrame(() => tell({ drawn: true })));
  }

  const nextFrame = window.requestAnimationFrame?.bind(window);
  window.addEventListener("load", () => setTimeout(loaded, 0), { once: true });
  // A font or a counter that never answers must not leave the wallpaper without its settings.
  document.addEventListener("DOMContentLoaded", () => setTimeout(loaded, 3000), { once: true });

  window.wallpaperRequestRandomFileForProperty = (name, answer) => {
    const files = settings.folders[name] ?? [];
    if (files.length > 0 && typeof answer === "function") {
      setTimeout(() => guarded(answer, name, files[Math.floor(Math.random() * files.length)]), 0);
    }
  };

  // Sound and media

  let ear = null;

  window.wallpaperRegisterAudioListener = work => {
    ear = typeof work === "function" ? work : null;
    tell({ listens: ear !== null });
  };
  window.wallpaperRegisterMediaStatusListener = work => setTimeout(() => guarded(work, { enabled: false }), 0);
  for (const kind of ["Properties", "Thumbnail", "Playback", "Timeline"]) window[`wallpaperRegisterMedia${kind}Listener`] = () => {};
  window.wallpaperMediaIntegration = { PLAYBACK_STOPPED: 0, PLAYBACK_PLAYING: 1, PLAYBACK_PAUSED: 2 };

  // Loudness: the page sets its own volume, and it is scaled by the one of the wallpaper.

  let loudness = 1;
  // Track live objects without making the wallpaper their last owner.
  function liveObjects() {
    const refs = new Set();
    const known = new WeakSet();
    const retired = new FinalizationRegistry(ref => refs.delete(ref));
    return {
      add(object) {
        if (known.has(object)) return;
        const ref = new WeakRef(object);
        refs.add(ref);
        known.add(object);
        retired.register(object, ref);
      },
      forEach(visit) {
        for (const ref of refs) {
          const object = ref.deref();
          if (object === undefined) refs.delete(ref);
          else visit(object);
        }
      },
    };
  }

  const masters = liveObjects();
  const own = new WeakMap();
  const media = liveObjects();
  const volume = window.HTMLMediaElement && Object.getOwnPropertyDescriptor(HTMLMediaElement.prototype, "volume");

  function level(element) {
    volume.set.call(element, Math.min(1, Math.max(0, (own.get(element) ?? 1) * loudness)));
  }

  if (volume) {
    const { play } = HTMLMediaElement.prototype;
    Object.defineProperty(HTMLMediaElement.prototype, "volume", {
      configurable: true,
      enumerable: true,
      get() { return own.get(this) ?? 1; },
      set(value) {
        own.set(this, Number(value));
        level(this);
      },
    });
    define(HTMLMediaElement.prototype, "play", function () {
      media.add(this);
      level(this);
      return play.call(this);
    });
    const heard = event => {
      if (event.target instanceof HTMLMediaElement) {
        media.add(event.target);
        level(event.target);
      }
    };
    document.addEventListener("play", heard, true);
    document.addEventListener("loadedmetadata", heard, true);
  }

  if (window.AudioNode && window.AudioDestinationNode) {
    const { connect, disconnect } = AudioNode.prototype;
    const masterOf = new WeakMap();
    define(AudioNode.prototype, "connect", function (target, ...rest) {
      if (!(target instanceof AudioDestinationNode)) return connect.call(this, target, ...rest);
      let master = masterOf.get(target);
      if (master === undefined) {
        master = target.context.createGain();
        master.gain.value = loudness;
        connect.call(master, target);
        masterOf.set(target, master);
        masters.add(master);
      }
      connect.call(this, master, ...rest);
      return target;
    });
    define(AudioNode.prototype, "disconnect", function (...args) {
      if (args[0] instanceof AudioDestinationNode) args[0] = masterOf.get(args[0]) ?? args[0];
      return disconnect.apply(this, args);
    });
  }

  // Frames: no more of them than asked for, and none while the wallpaper is paused.

  let waiting = new Map();
  let serial = 0;
  let armed = false;
  let due = 0;

  function arm() {
    if (armed || settings.paused || waiting.size === 0) return;
    armed = true;
    nextFrame(frame);
  }

  function frame(now) {
    armed = false;
    const step = 1000 / settings.fps;
    // Screens draw at their own steps, so a frame a little early is better than one a whole step late.
    if (now < due - 4 && due - now < 2 * step) {
      arm();
      return;
    }
    due = Math.max(due + step, now);
    const works = waiting;
    waiting = new Map();
    for (const work of works.values()) guarded(work, now);
    arm();
  }

  if (nextFrame) {
    window.requestAnimationFrame = work => {
      waiting.set(++serial, work);
      arm();
      return serial;
    };
    window.cancelAnimationFrame = id => { waiting.delete(id); };
  }

  function pause(on) {
    if (settings.paused === on) return;
    settings.paused = on;
    if (greeted) say("setPaused", on);
    arm();
  }

  // The mouse: clicks on the desktop never reach the page by themselves.

  const POINTER = 1;
  let over = null;
  let pressed = null;
  let captured = null;
  let last = { x: 0, y: 0 };

  if (window.Element) {
    const { setPointerCapture, releasePointerCapture, hasPointerCapture } = Element.prototype;
    define(Element.prototype, "setPointerCapture", function (id) {
      if (id === POINTER) captured = this;
      else setPointerCapture.call(this, id);
    });
    define(Element.prototype, "releasePointerCapture", function (id) {
      if (id !== POINTER) releasePointerCapture.call(this, id);
      else if (captured === this) captured = null;
    });
    define(Element.prototype, "hasPointerCapture", function (id) {
      return id === POINTER ? captured === this : hasPointerCapture.call(this, id);
    });
  }

  function above(element) {
    const list = [];
    for (let node = element; node instanceof Element; node = node.parentElement) list.push(node);
    return list;
  }

  // Where a click is meant for the page. Anywhere else it belongs to the desktop as well, and a screen full of
  // clicks would leave the icons there out of reach.

  const PRESSES = new Set(["click", "mousedown", "mouseup", "pointerdown", "pointerup"]);
  const TAKERS = "a[href], button, input, select, textarea, label, summary, video[controls], audio[controls], [role=button], [draggable=true]";
  const CURSORS = /pointer|grab|move|resize|text/;
  const LARGEST = 0.4;
  const wanting = new WeakSet();
  let grip = "null";
  let moves = 0;

  if (window.EventTarget) {
    const { addEventListener } = EventTarget.prototype;
    define(EventTarget.prototype, "addEventListener", function (name, ...rest) {
      const target = this ?? window;
      if (PRESSES.has(name)) wanting.add(target);
      return addEventListener.call(target, name, ...rest);
    });
  }

  function takes(node) {
    return wanting.has(node) || node.onclick || node.onmousedown || node.onpointerdown || node.matches(TAKERS)
      || CURSORS.test(getComputedStyle(node).cursor);
  }

  function hold(target) {
    let found = null;
    for (const node of above(target)) {
      const { left, top, right, bottom } = node.getBoundingClientRect();
      if ((right - left) * (bottom - top) > innerWidth * innerHeight * LARGEST) break;
      if (takes(node)) {
        found = [left / innerWidth, top / innerHeight, right / innerWidth, bottom / innerHeight];
        break;
      }
    }
    const said = JSON.stringify(found);
    if (said !== grip) {
      grip = said;
      tell({ grip: found });
    }
  }

  function point(kind, x, y) {
    const target = document.elementFromPoint(x, y) ?? document.documentElement;
    if (!target) return;
    const moved = { movementX: x - last.x, movementY: y - last.y };
    last = { x, y };
    const buttons = kind === "down" || (kind === "move" && pressed) ? 1 : 0;
    const place = { view: window, clientX: x, clientY: y, screenX: x, screenY: y, button: kind === "move" ? -1 : 0, buttons, ...moved };
    const send = (where, name, extra = {}) => {
      const note = { bubbles: true, cancelable: true, composed: true, ...place, ...extra };
      const pointer = { ...note, pointerId: POINTER, pointerType: "mouse", isPrimary: true, pressure: buttons ? 0.5 : 0 };
      if (name !== "click") where.dispatchEvent(new PointerEvent(`pointer${name}`, pointer));
      const mouse = { ...note, button: Math.max(note.button, 0) };
      const type = name === "click" ? name : `mouse${name}`;
      (name === "click" || !captured ? where : target).dispatchEvent(new MouseEvent(type, mouse));
    };
    // An element may move by itself, so the place is looked up again now and then.
    if (target !== over || kind !== "move" || ++moves % 8 === 0) hold(target);
    if (target !== over) {
      const [left, entered] = [above(over), above(target)];
      if (over?.isConnected) send(over, "out", { relatedTarget: target });
      for (const node of left) if (!entered.includes(node)) send(node, "leave", { bubbles: false, relatedTarget: target });
      send(target, "over", { relatedTarget: over });
      for (const node of entered.reverse()) if (!left.includes(node)) send(node, "enter", { bubbles: false, relatedTarget: over });
      over = target;
    }
    const taker = captured?.isConnected ? captured : target;
    if (kind === "down") {
      pressed = target;
      send(taker, "down", { detail: 1 });
    } else if (kind === "up") {
      send(taker, "up", { detail: 1 });
      const same = above(target).find(node => pressed?.isConnected && node.contains(pressed));
      if (same) send(same, "click", { detail: 1 });
      [pressed, captured] = [null, null];
    } else {
      send(taker, "move");
    }
  }

  const livewall = {
    start({ users, folders, fps, loudness: wanted, paused }) {
      Object.assign(settings, { users, folders, fps, known: true });
      this.volume(wanted);
      if (paused) pause(true);
      greeted = null;
      greet();
    },
    change(name, note) {
      settings.users[name] = note;
      if (greeted) say("applyUserProperties", { [name]: structuredClone(note) });
    },
    folder(name, files) {
      const old = settings.folders[name] ?? [];
      settings.folders[name] = files;
      const gone = old.filter(file => !files.includes(file));
      if (greeted && gone.length > 0) say("userDirectoryFilesRemoved", name, gone);
      if (greeted) say("userDirectoryFilesAddedOrChanged", name, [...files]);
    },
    rate(fps) {
      if (settings.fps === fps) return;
      settings.fps = fps;
      if (greeted) say("applyGeneralProperties", { fps });
    },
    volume(value) {
      loudness = value;
      if (volume) media.forEach(level);
      masters.forEach(master => { master.gain.value = value; });
    },
    hear(levels) {
      if (ear !== null) guarded(ear, levels);
    },
    pause,
    point: (kind, x, y) => guarded(point, kind, x, y),
  };
  Object.defineProperty(window, "__livewall", { value: Object.freeze(livewall) });
})();
