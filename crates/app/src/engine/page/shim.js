(() => {
  if (window.__livewallHost) return;

  const post = message => {
    try { window.webkit.messageHandlers.livewallPage.postMessage(JSON.stringify(message)); } catch (error) {}
  };
  const report = error => {
    try { console.error(error); } catch (ignored) {}
  };

  window.addEventListener('contextmenu', event => event.preventDefault(), true);
  window.addEventListener('dragstart', event => event.preventDefault(), true);
  try {
    const rule = '@layer { * { -webkit-user-drag: none !important; } }';
    const sheet = new CSSStyleSheet();
    sheet.replaceSync(rule);
    document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
    const style = document.createElementNS('http://www.w3.org/1999/xhtml', 'style');
    style.textContent = rule;
    document.documentElement.appendChild(style);
  } catch (error) {}

  let paused = false;
  let listener = null;
  let lastPaused = null;
  let pausedTakenIn = null;
  const propertySets = {
    applyUserProperties: { latest: null, delivered: null },
    applyGeneralProperties: { latest: null, delivered: null }
  };
  const directories = new Map();
  const filesTakenIn = new Map();

  const canonical = value => {
    if (value === null || typeof value !== 'object') return JSON.stringify(value);
    if (Array.isArray(value)) return '[' + value.map(canonical).join(',') + ']';
    return '{' + Object.keys(value).sort().map(key => JSON.stringify(key) + ':' + canonical(value[key])).join(',') + '}';
  };
  const call = (name, ...args) => {
    if (listener && typeof listener[name] === 'function') {
      try { listener[name](...args); return true; } catch (error) { report(error); }
    }
    return false;
  };
  const deliverProperties = (name, properties) => {
    const set = propertySets[name];
    set.latest = properties;
    if (!listener || typeof listener[name] !== 'function') return false;
    const source = properties !== null && typeof properties === 'object' ? properties : {};
    const keys = Object.keys(source);
    const snapshot = new Map(keys.map(key => [key, canonical(source[key])]));
    let payload = properties;
    if (set.delivered) {
      const changed = keys.filter(key => set.delivered.get(key) !== snapshot.get(key));
      if (changed.length === 0) return false;
      payload = {};
      for (const key of changed) payload[key] = source[key];
    }
    if (!call(name, payload)) return false;
    set.delivered = snapshot;
    return true;
  };
  const deliverDirectoryFiles = (property, files) => {
    const known = directories.get(property) || [];
    const merged = known.concat(files.filter(file => !known.includes(file)));
    directories.set(property, merged);
    if (!filesTakenIn.has(property)) filesTakenIn.set(property, new Set());
    const taken = filesTakenIn.get(property);
    const accepted = call('userDirectoryFilesAddedOrChanged', property, files);
    for (const file of files) {
      if (accepted) taken.add(file); else taken.delete(file);
    }
  };
  const removeDirectoryFiles = (property, files) => {
    const known = directories.get(property);
    if (known) directories.set(property, known.filter(file => !files.includes(file)));
    const taken = filesTakenIn.get(property);
    if (taken) for (const file of files) taken.delete(file);
    call('userDirectoryFilesRemoved', property, files);
  };

  let replayQueued = false;
  const replay = () => {
    for (const [property, files] of directories) {
      const taken = filesTakenIn.get(property) || new Set();
      const owed = files.filter(file => !taken.has(file));
      if (owed.length > 0) deliverDirectoryFiles(property, owed);
    }
    if (propertySets.applyGeneralProperties.latest) deliverProperties('applyGeneralProperties', propertySets.applyGeneralProperties.latest);
    if (propertySets.applyUserProperties.latest) deliverProperties('applyUserProperties', propertySets.applyUserProperties.latest);
    if (lastPaused !== null && lastPaused !== pausedTakenIn && call('setPaused', lastPaused)) pausedTakenIn = lastPaused;
  };
  const queueReplay = () => {
    if (replayQueued) return;
    replayQueued = true;
    queueMicrotask(() => {
      replayQueued = false;
      replay();
    });
  };
  Object.defineProperty(window, 'wallpaperPropertyListener', {
    configurable: true,
    enumerable: true,
    get() { return listener; },
    set(value) {
      listener = value;
      propertySets.applyUserProperties.delivered = null;
      propertySets.applyGeneralProperties.delivered = null;
      filesTakenIn.clear();
      queueReplay();
    }
  });

  const nativeRaf = window.requestAnimationFrame.bind(window);
  const nativeCancelRaf = window.cancelAnimationFrame.bind(window);
  const nativeSetTimeout = window.setTimeout.bind(window);
  const nativeClearTimeout = window.clearTimeout.bind(window);
  const nativeSetInterval = window.setInterval.bind(window);
  const nativeClearInterval = window.clearInterval.bind(window);
  const NativeAudioContext = window.AudioContext || window.webkitAudioContext;
  const contexts = new Set();
  const suspendedContexts = new Set();
  const heldRaf = new Map();
  const heldTimeouts = new Map();
  let syntheticSequence = 0x40000000;
  const nextSyntheticId = () => {
    syntheticSequence += 1;
    if (syntheticSequence >= 0x7fffffff) syntheticSequence = 0x40000000;
    return syntheticSequence;
  };
  const contextRef = context => {
    const ref = typeof WeakRef === 'function' ? new WeakRef(context) : { deref: () => context };
    const drop = () => {
      contexts.delete(ref);
      suspendedContexts.delete(ref);
    };
    try { context.addEventListener('statechange', () => { if (context.state === 'closed') drop(); }); } catch (error) {}
    try {
      const nativeClose = context.close;
      if (typeof nativeClose === 'function') {
        context.close = function () {
          const result = nativeClose.apply(this, arguments);
          drop();
          return result;
        };
      }
    } catch (error) {}
    contexts.add(ref);
    return ref;
  };
  const eachContext = (set, action) => {
    for (const ref of [...set]) {
      const context = ref && typeof ref.deref === 'function' ? ref.deref() : ref;
      if (!context || context.state === 'closed') {
        set.delete(ref);
        continue;
      }
      action(context, ref);
    }
  };

  if (typeof NativeAudioContext === 'function') {
    const WrappedAudioContext = function () {
      const context = new NativeAudioContext(...arguments);
      const ref = contextRef(context);
      if (paused) {
        suspendedContexts.add(ref);
        try { context.suspend(); } catch (error) {}
      }
      return context;
    };
    WrappedAudioContext.prototype = NativeAudioContext.prototype;
    window.AudioContext = WrappedAudioContext;
    if (window.webkitAudioContext) window.webkitAudioContext = WrappedAudioContext;
  }

  window.requestAnimationFrame = callback => {
    if (typeof callback !== 'function') return nativeRaf(callback);
    if (!paused) return nativeRaf(callback);
    const id = nextSyntheticId();
    heldRaf.set(id, { callback, nativeId: null });
    return id;
  };
  window.cancelAnimationFrame = id => {
    if (typeof id === 'number' && heldRaf.has(id)) {
      const record = heldRaf.get(id);
      heldRaf.delete(id);
      if (record.nativeId !== null) nativeCancelRaf(record.nativeId);
      return;
    }
    nativeCancelRaf(id);
  };
  window.setTimeout = function (callback, delay) {
    if (typeof callback !== 'function') return nativeSetTimeout(callback, delay);
    if (!paused) return nativeSetTimeout(callback, delay);
    const id = nextSyntheticId();
    heldTimeouts.set(id, { callback, delay: Number(delay) || 0, nativeId: null });
    return id;
  };
  window.clearTimeout = id => {
    if (typeof id === 'number' && heldTimeouts.has(id)) {
      const record = heldTimeouts.get(id);
      heldTimeouts.delete(id);
      if (record.nativeId !== null) nativeClearTimeout(record.nativeId);
      return;
    }
    nativeClearTimeout(id);
  };
  window.setInterval = function (callback, delay) {
    if (typeof callback !== 'function') return nativeSetInterval(callback, delay);
    return nativeSetInterval(() => {
      if (!paused) callback();
    }, delay);
  };
  window.clearInterval = id => nativeClearInterval(id);

  let pauseStyle = null;
  const applyPaused = next => {
    paused = next;
    if (paused) {
      eachContext(contexts, (context, ref) => {
        if (context.state === 'running') {
          suspendedContexts.add(ref);
          try { context.suspend(); } catch (error) {}
        }
      });
      try {
        if (!pauseStyle && document.documentElement) {
          pauseStyle = document.createElementNS('http://www.w3.org/1999/xhtml', 'style');
          pauseStyle.textContent = '*, *::before, *::after { animation-play-state: paused !important; }';
          document.documentElement.appendChild(pauseStyle);
        }
      } catch (error) {}
      return;
    }
    if (pauseStyle) {
      try { pauseStyle.remove(); } catch (error) {}
      pauseStyle = null;
    }
    eachContext(suspendedContexts, context => {
      try { context.resume(); } catch (error) {}
    });
    suspendedContexts.clear();
    for (const [id, record] of [...heldRaf.entries()]) {
      if (heldRaf.get(id) !== record) continue;
      record.nativeId = nativeRaf(() => {
        if (heldRaf.get(id) === record) heldRaf.delete(id);
        record.callback();
      });
    }
    for (const [id, record] of [...heldTimeouts.entries()]) {
      if (heldTimeouts.get(id) !== record) continue;
      record.nativeId = nativeSetTimeout(() => {
        if (heldTimeouts.get(id) !== record) return;
        heldTimeouts.delete(id);
        record.callback();
      }, record.delay);
    }
  };

  let audioListener = null;
  window.wallpaperRegisterAudioListener = value => {
    const next = typeof value === 'function' ? value : null;
    const had = audioListener !== null;
    audioListener = next;
    if (next !== null && !had) post({ type: 'audioSubscribed' });
    if (next === null && had) post({ type: 'audioUnsubscribed' });
  };

  const MEDIA_SLOTS = ['status', 'properties', 'thumbnail', 'playback', 'timeline'];
  const mediaListeners = {};
  const mediaValue = {};
  const mediaEncoded = {};
  let mediaDisabled = false;
  const mediaCount = () => MEDIA_SLOTS.reduce((total, slot) => total + (mediaListeners[slot] ? 1 : 0), 0);
  const fireMedia = (slot, event) => {
    const target = mediaListeners[slot];
    if (!target) return;
    try { target(event); } catch (error) { report(error); }
  };
  for (const slot of MEDIA_SLOTS) {
    mediaListeners[slot] = null;
    mediaValue[slot] = null;
    mediaEncoded[slot] = null;
    const name = 'wallpaperRegisterMedia' + slot.charAt(0).toUpperCase() + slot.slice(1) + 'Listener';
    window[name] = value => {
      const next = typeof value === 'function' ? value : null;
      const before = mediaCount();
      mediaListeners[slot] = next;
      mediaEncoded[slot] = null;
      const after = mediaCount();
      if (before === 0 && after > 0) post({ type: 'mediaSubscribed' });
      else if (before > 0 && after === 0) post({ type: 'mediaUnsubscribed' });
    };
  }
  const PLAYBACK_STOPPED = 0;
  const PLAYBACK_PLAYING = 1;
  const PLAYBACK_PAUSED = 2;
  window.wallpaperMediaIntegration = Object.freeze({
    PLAYBACK_PLAYING,
    PLAYBACK_PAUSED,
    PLAYBACK_STOPPED,
    playback: Object.freeze({ PLAYING: PLAYBACK_PLAYING, PAUSED: PLAYBACK_PAUSED, STOPPED: PLAYBACK_STOPPED })
  });

  const randomCallbacks = new Map();
  let randomSequence = 0;
  window.wallpaperRequestRandomFileForProperty = (property, callback) => {
    if (typeof property !== 'string' || property === '' || typeof callback !== 'function') return;
    if (randomCallbacks.size >= 32) return;
    const requestId = 'r' + (++randomSequence);
    randomCallbacks.set(requestId, callback);
    post({ type: 'randomFileRequest', requestId, propertyId: property });
  };

  window.wallpaperGetUtilities = () => ({
    isScreensaver: () => false,
    isWallpaper: () => true
  });

  let masterVolume = 1;
  let masterMuted = false;
  let masterGain = 1;
  const mediaVolumes = new WeakMap();
  const mediaMutedFlags = new WeakMap();
  const mediaTracked = new WeakSet();
  const trackedMedia = new Set();
  const mediaProto = typeof HTMLMediaElement === 'function' ? HTMLMediaElement.prototype : null;
  const nativeVolume = mediaProto ? Object.getOwnPropertyDescriptor(mediaProto, 'volume') : null;
  const nativeMuted = mediaProto ? Object.getOwnPropertyDescriptor(mediaProto, 'muted') : null;
  const mediaVolume = element => {
    const value = mediaVolumes.get(element);
    return typeof value === 'number' ? value : 1;
  };
  const mediaMuted = element => mediaMutedFlags.get(element) === true;
  const applyMedia = element => {
    if (!nativeVolume || !nativeMuted || typeof nativeVolume.set !== 'function' || typeof nativeMuted.set !== 'function') return;
    try { nativeVolume.set.call(element, mediaVolume(element) * masterVolume); } catch (error) {}
    try { nativeMuted.set.call(element, mediaMuted(element) || masterMuted); } catch (error) {}
  };
  const eachMedia = action => {
    for (const ref of [...trackedMedia]) {
      const element = ref && typeof ref.deref === 'function' ? ref.deref() : ref;
      if (!element) {
        trackedMedia.delete(ref);
        continue;
      }
      action(element);
    }
  };
  const trackMedia = element => {
    if (!element || typeof element !== 'object') return element;
    if (!mediaTracked.has(element)) {
      mediaTracked.add(element);
      trackedMedia.add(typeof WeakRef === 'function' ? new WeakRef(element) : { deref: () => element });
      applyMedia(element);
    }
    return element;
  };
  const scanMedia = root => {
    try {
      if (!root || typeof root.querySelectorAll !== 'function') return;
      root.querySelectorAll('audio,video').forEach(trackMedia);
    } catch (error) {}
  };
  if (mediaProto && nativeVolume && nativeMuted
    && typeof nativeVolume.get === 'function' && typeof nativeVolume.set === 'function'
    && typeof nativeMuted.get === 'function' && typeof nativeMuted.set === 'function') {
    Object.defineProperty(mediaProto, 'volume', {
      configurable: true,
      enumerable: true,
      get() { return mediaVolume(this); },
      set(value) {
        const number = Number(value);
        if (!Number.isFinite(number)) return;
        mediaVolumes.set(this, Math.min(1, Math.max(0, number)));
        trackMedia(this);
        applyMedia(this);
      }
    });
    Object.defineProperty(mediaProto, 'muted', {
      configurable: true,
      enumerable: true,
      get() { return mediaMuted(this); },
      set(value) {
        mediaMutedFlags.set(this, !!value);
        trackMedia(this);
        applyMedia(this);
      }
    });
    const nativePlay = mediaProto.play;
    if (typeof nativePlay === 'function') {
      mediaProto.play = function () {
        trackMedia(this);
        return nativePlay.apply(this, arguments);
      };
    }
    eachMedia(element => applyMedia(element));
  }
  const NativeAudio = window.Audio;
  if (typeof NativeAudio === 'function') {
    const WrappedAudio = function () {
      const element = new NativeAudio(...arguments);
      trackMedia(element);
      return element;
    };
    WrappedAudio.prototype = NativeAudio.prototype;
    window.Audio = WrappedAudio;
  }
  try {
    scanMedia(document);
    if (typeof MutationObserver === 'function' && document.documentElement) {
      const observer = new MutationObserver(records => {
        for (const record of records) {
          for (const node of record.addedNodes) {
            if (!node || node.nodeType !== 1) continue;
            if (node.tagName === 'AUDIO' || node.tagName === 'VIDEO') trackMedia(node);
            scanMedia(node);
          }
        }
      });
      observer.observe(document.documentElement, { childList: true, subtree: true });
    }
    document.addEventListener('DOMContentLoaded', () => scanMedia(document), { once: true });
    window.addEventListener('load', () => scanMedia(document), { once: true });
  } catch (error) {}

  const masterGains = new WeakMap();
  const offlineContext = context => {
    try {
      if (typeof OfflineAudioContext === 'function' && context instanceof OfflineAudioContext) return true;
      if (typeof webkitOfflineAudioContext === 'function' && context instanceof webkitOfflineAudioContext) return true;
    } catch (error) {}
    return false;
  };
  const masterGainFor = context => {
    let gain = masterGains.get(context);
    if (gain) return gain;
    if (typeof context.createGain !== 'function') return null;
    try {
      gain = context.createGain();
      gain.gain.value = masterGain;
      masterGains.set(context, gain);
      return gain;
    } catch (error) {
      return null;
    }
  };
  const destinationGain = (node, destination, create) => {
    try {
      const context = node.context;
      if (destination && context && destination === context.destination
        && typeof AudioDestinationNode === 'function' && destination instanceof AudioDestinationNode
        && !offlineContext(context)) {
        const existing = masterGains.get(context);
        if (existing) return node !== existing ? existing : null;
        if (create && typeof context.createGain === 'function') {
          const gain = masterGainFor(context);
          if (gain && node !== gain) return gain;
        }
      }
    } catch (error) { report(error); }
    return null;
  };
  if (typeof AudioNode === 'function' && typeof AudioNode.prototype.connect === 'function') {
    const nativeConnect = AudioNode.prototype.connect;
    AudioNode.prototype.connect = function (destination) {
      try {
        const gain = destinationGain(this, destination, true);
        if (gain) {
          const output = arguments.length > 1 ? arguments[1] : 0;
          const input = arguments.length > 2 ? arguments[2] : 0;
          if (arguments.length > 2) nativeConnect.call(this, gain, output, input);
          else if (arguments.length > 1) nativeConnect.call(this, gain, output);
          else nativeConnect.call(this, gain);
          return nativeConnect.call(gain, destination, 0, input);
        }
      } catch (error) { report(error); }
      return nativeConnect.apply(this, arguments);
    };
    if (typeof AudioNode.prototype.disconnect === 'function') {
      const nativeDisconnect = AudioNode.prototype.disconnect;
      AudioNode.prototype.disconnect = function (destination) {
        const gain = arguments.length > 0 ? destinationGain(this, destination, false) : null;
        if (gain) {
          if (arguments.length > 2) return nativeDisconnect.call(this, gain, arguments[1], arguments[2]);
          if (arguments.length > 1) return nativeDisconnect.call(this, gain, arguments[1]);
          return nativeDisconnect.call(this, gain);
        }
        return nativeDisconnect.apply(this, arguments);
      };
    }
  }
  const applyMasterAudio = (volume, muted) => {
    const number = Number(volume);
    masterVolume = Number.isFinite(number) ? Math.min(1, Math.max(0, number)) : 1;
    masterMuted = !!muted;
    masterGain = masterMuted ? 0 : masterVolume;
    eachMedia(applyMedia);
    eachContext(contexts, context => {
      const gain = masterGains.get(context);
      if (gain) {
        try { gain.gain.value = masterGain; } catch (error) {}
      }
    });
  };
  window.addEventListener('dragstart', event => event.preventDefault(), true);
  const noDrag = new CSSStyleSheet();
  noDrag.replaceSync('* { -webkit-user-drag: none !important; }');
  document.adoptedStyleSheets = [...document.adoptedStyleSheets, noDrag];

  window.__livewallHost = Object.freeze({
    setAudio(volume, muted) { applyMasterAudio(volume, muted); },
    applyUserProperties(properties) { deliverProperties('applyUserProperties', properties); },
    applyGeneralProperties(properties) { deliverProperties('applyGeneralProperties', properties); },
    setPaused(value) {
      const next = !!value;
      lastPaused = next;
      if (next) {
        if (call('setPaused', true)) pausedTakenIn = true;
        applyPaused(true);
      } else {
        applyPaused(false);
        if (call('setPaused', false)) pausedTakenIn = false;
      }
    },
    deliverAudio(bins) {
      if (!audioListener) return false;
      try { audioListener(bins); return true; } catch (error) { report(error); return false; }
    },
    deliverMedia(slot, event) {
      if (!MEDIA_SLOTS.includes(slot)) return;
      if (slot === 'status') {
        mediaDisabled = event.enabled === false;
        if (mediaDisabled) {
          for (const name of MEDIA_SLOTS) {
            if (name === 'status') continue;
            mediaValue[name] = null;
            mediaEncoded[name] = null;
          }
        }
      } else if (mediaDisabled) return;
      const encoded = JSON.stringify(Object.keys(event).sort().map(key => [key, event[key]]));
      if (mediaEncoded[slot] === encoded) return;
      mediaEncoded[slot] = encoded;
      mediaValue[slot] = event;
      fireMedia(slot, event);
    },
    deliverRandomFile(requestId, property, filePath) {
      const callback = randomCallbacks.get(requestId);
      if (!callback) return;
      randomCallbacks.delete(requestId);
      try { callback(property, filePath); } catch (error) { report(error); }
    },
    userDirectoryFilesAddedOrChanged(property, files) { deliverDirectoryFiles(property, files); },
    userDirectoryFilesRemoved(property, files) { removeDirectoryFiles(property, files); }
  });
})();
