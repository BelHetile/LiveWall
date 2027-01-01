(() => {
  if (window.__livewallFileCompat) return;
  Object.defineProperty(window, '__livewallFileCompat', { value: true });
  if (location.protocol !== 'file:') return;

  const TYPES = {
    html: 'text/html', htm: 'text/html', js: 'text/javascript', mjs: 'text/javascript',
    css: 'text/css', json: 'application/json', wasm: 'application/wasm', txt: 'text/plain',
    xml: 'text/xml', svg: 'image/svg+xml', png: 'image/png', jpg: 'image/jpeg',
    jpeg: 'image/jpeg', gif: 'image/gif', webp: 'image/webp', avif: 'image/avif',
    bmp: 'image/bmp', ico: 'image/x-icon', mp3: 'audio/mpeg', wav: 'audio/wav',
    ogg: 'audio/ogg', oga: 'audio/ogg', flac: 'audio/flac', m4a: 'audio/mp4',
    mp4: 'video/mp4', m4v: 'video/mp4', webm: 'video/webm', ogv: 'video/ogg',
    woff: 'font/woff', woff2: 'font/woff2', ttf: 'font/ttf', otf: 'font/otf'
  };
  const typeOf = url => {
    const path = String(url).split(/[?#]/)[0];
    const dot = path.lastIndexOf('.');
    return dot > path.lastIndexOf('/') ? TYPES[path.slice(dot + 1).toLowerCase()] : undefined;
  };
  const nativeFetch = window.fetch;
  if (typeof nativeFetch === 'function') {
    window.fetch = function (input, init) {
      const pending = nativeFetch.apply(this, arguments);
      const method = String((init && init.method) || (input && input.method) || 'GET').toUpperCase();
      if (method !== 'GET' && method !== 'HEAD') return pending;
      return pending.then(response => {
        if (response.status !== 0 || response.type !== 'basic' || !String(response.url).startsWith('file:')) return response;
        const headers = new Headers();
        const type = typeOf(response.url);
        if (type) headers.set('Content-Type', type);
        const served = new Response(response.body, { status: 200, statusText: 'OK', headers });
        Object.defineProperties(served, {
          url: { value: response.url },
          type: { value: 'basic' },
          redirected: { value: response.redirected }
        });
        return served;
      });
    };
  }
  if (typeof XMLHttpRequest === 'function') {
    const prototype = XMLHttpRequest.prototype;
    const status = Object.getOwnPropertyDescriptor(prototype, 'status');
    const statusText = Object.getOwnPropertyDescriptor(prototype, 'statusText');
    const responseURL = Object.getOwnPropertyDescriptor(prototype, 'responseURL').get;
    const served = xhr => status.get.call(xhr) === 0 && String(responseURL.call(xhr)).startsWith('file:');
    Object.defineProperties(prototype, {
      status: { ...status, get() { return served(this) ? 200 : status.get.call(this); } },
      statusText: { ...statusText, get() { return served(this) ? 'OK' : statusText.get.call(this); } }
    });
  }
})();
