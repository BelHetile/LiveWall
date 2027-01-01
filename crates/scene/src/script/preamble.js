'use strict';

const __weDefine = (target, methods) => {
    for (const name in methods) {
        Object.defineProperty(target, name, {
            value: methods[name],
            writable: true,
            configurable: true,
            enumerable: false,
        });
    }
};

const __weDeg = Math.PI / 180;
const __weRad = 180 / Math.PI;
let __weTransformRev = 0;
let __weBoneWorldEpoch = 0;

const __weDefineVector = (name, fields) => {
    const size = fields.length;
    const lenient = (value) => typeof value === 'number' && Number.isFinite(value) ? value : 0;
    const component = (other, index, rest) => {
        if (typeof other === 'number') return other;
        const value = other[fields[index]];
        if (value === undefined && rest !== undefined && other instanceof Vec2 && index >= 2) return rest;
        return value;
    };
    let Vector;
    const make = (values) => {
        const instance = new Vector();
        for (let i = 0; i < size; i++) instance[fields[i]] = values[i];
        return instance;
    };
    const combine = (self, other, rest, op) => {
        const values = new Array(size);
        for (let i = 0; i < size; i++) values[i] = op(self[fields[i]], component(other, i, rest));
        return make(values);
    };
    const each = (self, op) => {
        const values = new Array(size);
        for (let i = 0; i < size; i++) values[i] = op(self[fields[i]]);
        return make(values);
    };
    const bounded = (self, low, high, op) => {
        const values = new Array(size);
        for (let i = 0; i < size; i++) values[i] = op(self[fields[i]], component(low, i), component(high, i));
        return make(values);
    };
    Vector = class {
        constructor(a, b, c, d) {
            if (typeof a === 'number') {
                if (typeof b === 'number') {
                    if (size === 2) {
                        this[fields[0]] = a;
                        this[fields[1]] = b;
                        return;
                    }
                    if (typeof c === 'number') {
                        if (size === 3) {
                            this[fields[0]] = a;
                            this[fields[1]] = b;
                            this[fields[2]] = c;
                            return;
                        }
                        if (size === 4 && typeof d === 'number') {
                            this[fields[0]] = a;
                            this[fields[1]] = b;
                            this[fields[2]] = c;
                            this[fields[3]] = d;
                            return;
                        }
                    }
                }
                if (b === undefined && c === undefined && d === undefined) {
                    for (let i = 0; i < size; i++) this[fields[i]] = a;
                    return;
                }
            } else if (a instanceof Vector) {
                for (let i = 0; i < size; i++) {
                    const source = a[fields[i]];
                    this[fields[i]] = source === undefined ? 0 : source;
                }
                return;
            }
            if (Array.isArray(a)) {
                for (let i = 0; i < size; i++) this[fields[i]] = lenient(a[i]);
            } else if (typeof a === 'string') {
                const parts = a.trim().split(/[\s,]+/);
                for (let i = 0; i < size; i++) this[fields[i]] = parseFloat(parts[i]);
            } else if (a !== null && typeof a === 'object') {
                const isVector = a instanceof Vec2 || a instanceof Vec3 || a instanceof Vec4;
                for (let i = 0; i < size; i++) {
                    const source = a[fields[i]];
                    this[fields[i]] = isVector ? (source === undefined ? 0 : source) : lenient(source);
                }
            } else if (a === undefined) {
                for (let i = 0; i < size; i++) this[fields[i]] = 0;
            } else {
                const second = typeof b === 'number' ? b : a;
                let third = a;
                if (typeof c === 'number') third = c;
                else if (typeof b === 'number') third = 0;
                const fourth = typeof d === 'number' ? d : third;
                this[fields[0]] = a;
                this[fields[1]] = second;
                if (size >= 3) this[fields[2]] = third;
                if (size === 4) this[fields[3]] = fourth;
            }
        }
    };
    Object.defineProperty(Vector, 'name', { value: name, configurable: true });
    __weDefine(Vector.prototype, {
        length() { return Math.sqrt(this.lengthSqr()); },
        lengthSqr() {
            let sum = 0;
            for (let i = 0; i < size; i++) sum += this[fields[i]] * this[fields[i]];
            return sum;
        },
        distance(v) { return Math.sqrt(this.distanceSqr(v)); },
        distanceSqr(v) { return combine(this, v, undefined, (a, b) => a - b).lengthSqr(); },
        normalize() { return this.divide(this.length()); },
        copy() {
            const instance = new Vector();
            for (let i = 0; i < size; i++) instance[fields[i]] = this[fields[i]];
            return instance;
        },
        clone() { return this.copy(); },
        equals(other) {
            if (!(other instanceof Vector)) return false;
            for (let i = 0; i < size; i++) {
                if (!(Math.abs(this[fields[i]] - other[fields[i]]) < 1e-5)) return false;
            }
            return true;
        },
        isFinite() {
            for (let i = 0; i < size; i++) if (!Number.isFinite(this[fields[i]])) return false;
            return true;
        },
        negate() { return each(this, (value) => -value); },
        add(f) { return combine(this, f, 0, (a, b) => a + b); },
        subtract(f) { return combine(this, f, 0, (a, b) => a - b); },
        multiply(f) { return combine(this, f, 1, (a, b) => a * b); },
        divide(f) { return combine(this, f, 1, (a, b) => a / b); },
        dot(f) {
            let sum = 0;
            for (let i = 0; i < size; i++) sum += this[fields[i]] * f[fields[i]];
            return sum;
        },
        reflect(normal) { return this.subtract(normal.multiply(this.dot(normal) * 2)); },
        project(onto) {
            const lsq = onto.lengthSqr();
            return lsq === 0 ? each(this, () => 0) : onto.multiply(this.dot(onto) / lsq);
        },
        mix(other, amount) {
            const values = new Array(size);
            for (let i = 0; i < size; i++) {
                const from = this[fields[i]];
                values[i] = from + (component(other, i) - from) * component(amount, i);
            }
            return make(values);
        },
        min(v) { return combine(this, v, undefined, (a, b) => Math.min(a, b)); },
        max(v) { return combine(this, v, undefined, (a, b) => Math.max(a, b)); },
        clamp(low, high) {
            return bounded(this, low, high, (value, lo, hi) => Math.max(lo, Math.min(hi, value)));
        },
        abs() { return each(this, Math.abs); },
        sign() { return each(this, Math.sign); },
        round() { return each(this, Math.round); },
        floor() { return each(this, Math.floor); },
        ceil() { return each(this, Math.ceil); },
        fract() { return each(this, (value) => value - Math.floor(value)); },
        mod(v) { return combine(this, v, undefined, (a, b) => a - b * Math.floor(a / b)); },
        step(edge) { return combine(this, edge, undefined, (a, b) => a < b ? 0 : 1); },
        smoothStep(low, high) {
            return bounded(this, low, high, (value, lo, hi) => {
                const t = Math.max(0, Math.min(1, (value - lo) / (hi - lo)));
                return t * t * (3 - 2 * t);
            });
        },
        toString() { return fields.map((f) => String(this[f])).join(' '); },
        toConfigString() { return this.toString(); },
    });
    return Vector;
};

const Vec2 = __weDefineVector('Vec2', ['x', 'y']);
const Vec3 = __weDefineVector('Vec3', ['x', 'y', 'z']);
const Vec4 = __weDefineVector('Vec4', ['x', 'y', 'z', 'w']);

__weDefine(Vec2.prototype, {
    perpendicular() { return new Vec2(this.y, -this.x); },
    angle() { return Math.atan2(this.y, this.x) * __weRad; },
    angleBetween(v) {
        return Math.atan2(this.x * v.y - this.y * v.x, this.x * v.x + this.y * v.y) * __weRad;
    },
    rotate(degrees) {
        const turn = degrees * __weDeg;
        const c = Math.cos(turn), s = Math.sin(turn);
        return new Vec2(this.x * c - this.y * s, this.x * s + this.y * c);
    },
});

__weDefine(Vec3.prototype, {
    cross(v) {
        return new Vec3(this.y * v.z - this.z * v.y,
            this.z * v.x - this.x * v.z,
            this.x * v.y - this.y * v.x);
    },
    refract(normal, eta) {
        const cosIncident = this.dot(normal);
        const radicand = 1 - eta * eta * (1 - cosIncident * cosIncident);
        return radicand < 0
            ? new Vec3(0, 0, 0)
            : normal.multiply(-(eta * cosIncident + Math.sqrt(radicand))).add(this.multiply(eta));
    },
    angleBetween(v) {
        const magnitude = Math.sqrt(this.lengthSqr() * v.lengthSqr());
        if (magnitude === 0) return 0;
        const cosine = Math.min(1, Math.max(-1, this.dot(v) / magnitude));
        return Math.acos(cosine) * __weRad;
    },
    toSpherical() {
        const length = this.length();
        return length === 0
            ? new Vec3(0, 0, 0)
            : new Vec3(length, Math.acos(this.y / length) * __weRad, Math.atan2(this.z, this.x) * __weRad);
    },
});

Object.defineProperty(Vec3, 'fromSpherical', {
    value(radius, polarDegrees, azimuthDegrees) {
        const polar = polarDegrees * __weDeg, azimuth = azimuthDegrees * __weDeg;
        const ring = radius * Math.sin(polar);
        return new Vec3(ring * Math.cos(azimuth), radius * Math.cos(polar), ring * Math.sin(azimuth));
    },
    writable: true,
    configurable: true,
    enumerable: false,
});

globalThis.Vec2 = Vec2;
globalThis.Vec3 = Vec3;
globalThis.Vec4 = Vec4;
globalThis.__WEVec2 = Vec2;
globalThis.__WEVec3 = Vec3;
globalThis.__WEVec4 = Vec4;
globalThis.__weMakeVec2 = (x, y) => new Vec2(x, y);
globalThis.__weMakeVec3 = (x, y, z) => new Vec3(x, y, z);

globalThis.__WE_MODULES = {
    WEMath: {
        deg2rad: Math.PI / 180.0,
        rad2deg: 180.0 / Math.PI,
        mix(a, b, t) { return a + (b - a) * t; },
        clamp(v, lo, hi) { return Math.min(Math.max(v, lo), hi); },
        smoothStep(edge0, edge1, x) {
            const d = edge1 - edge0;
            const t = d !== 0 ? Math.min(Math.max((x - edge0) / d, 0.0), 1.0) : 0.0;
            return t * t * (3.0 - 2.0 * t);
        },
        sign(x) { return x > 0 ? 1 : (x < 0 ? -1 : 0); },
        fract(x) { return x - Math.floor(x); },
        mod(x, y) { return y !== 0 ? ((x % y) + y) % y : 0; },
        step(edge, x) { return x < edge ? 0.0 : 1.0; },
    },
    WEColor: {
        normalizeColor(v) {
            if (typeof v === 'string') return new Vec3(v);
            if (v instanceof Vec3) return v.copy();
            return new Vec3(1, 1, 1);
        },
        rgb2hsv(c) {
            const r = c.x, g = c.y, b = c.z;
            const max = Math.max(r, g, b), min = Math.min(r, g, b);
            const d = max - min;
            let h = 0;
            const s = max === 0 ? 0 : d / max;
            const v = max;
            if (d !== 0) {
                if (max === r) h = ((g - b) / d + (g < b ? 6 : 0)) / 6;
                else if (max === g) h = ((b - r) / d + 2) / 6;
                else h = ((r - g) / d + 4) / 6;
            }
            return new Vec3(h, s, v);
        },
        hsv2rgb(c) {
            const h = c.x, s = c.y, v = c.z;
            const i = Math.floor(h * 6);
            const f = h * 6 - i;
            const p = v * (1 - s);
            const q = v * (1 - f * s);
            const t = v * (1 - (1 - f) * s);
            switch (i % 6) {
                case 0: return new Vec3(v, t, p);
                case 1: return new Vec3(q, v, p);
                case 2: return new Vec3(p, v, t);
                case 3: return new Vec3(p, q, v);
                case 4: return new Vec3(t, p, v);
                default: return new Vec3(v, p, q);
            }
        },
    },
    WEVector: {
        angleVector2(deg) {
            const r = deg * (Math.PI / 180.0);
            return new Vec2(Math.cos(r), Math.sin(r));
        },
        vectorAngle2(v) {
            return Math.atan2(v.y, v.x) * (180.0 / Math.PI);
        },
        angleVector3(angles) {
            const pitch = ((angles && angles.x) || 0) * (Math.PI / 180.0);
            const yaw = ((angles && angles.y) || 0) * (Math.PI / 180.0);
            const cp = Math.cos(pitch);
            return new Vec3(cp * Math.cos(yaw), Math.sin(pitch), cp * Math.sin(yaw));
        },
        vectorAngle3(v) {
            const vx = (v && v.x) || 0;
            const vy = (v && v.y) || 0;
            const vz = (v && v.z) || 0;
            const horiz = Math.hypot(vx, vz);
            const pitch = Math.atan2(vy, horiz) * (180.0 / Math.PI);
            const yaw = Math.atan2(vz, vx) * (180.0 / Math.PI);
            return new Vec3(pitch, yaw, 0);
        },
    },
};

globalThis.shared = {};

globalThis.__createScriptPropertiesWithOverrides = function(overrides) {
    const props = {};
    const addField = function(cfg) {
        if (cfg && typeof cfg.name === 'string') {
            let val = cfg.value;
            if (overrides && Object.prototype.hasOwnProperty.call(overrides, cfg.name)) {
                val = overrides[cfg.name];
            }
            props[cfg.name] = val;
        }
        return builder;
    };
    const addColorField = function(cfg) {
        if (cfg && typeof cfg.name === 'string') {
            let val = cfg.value;
            if (overrides && Object.prototype.hasOwnProperty.call(overrides, cfg.name)) {
                val = overrides[cfg.name];
            }
            props[cfg.name] = typeof val === 'string' ? new Vec3(val) : val;
        }
        return builder;
    };
    const builder = {
        addSlider: addField,
        addCheckbox: addField,
        addText: addField,
        addCombo: addField,
        addColor: addColorField,
        addFile: addField,
        addDirectory: addField,
        addTextBox: addField,
        finish() { return props; },
    };
    return builder;
};

globalThis.createScriptProperties = function() {
    return globalThis.__createScriptPropertiesWithOverrides(null);
};

globalThis.__weTimers = [];
globalThis.__weNextTimerId = 1;
globalThis.__weAudioBuffers = [];
globalThis.__weScripts = [];
globalThis.__weLayers = new Map();
globalThis.__weLayerList = [];
globalThis.__weDirtyLayerList = [];
globalThis.__weBoneUsedList = [];
const __weFieldBits = { origin: 1, scale: 2, angles: 4, alpha: 8, visible: 16, color: 32, text: 64, volume: 128, texFrame: 256 };
globalThis.__weOrderChanged = false;
globalThis.__weCurrentLayer = null;
globalThis.__weLayerOps = [];
globalThis.__weSoundTriggers = [];
globalThis.__weNextKey = 1;
globalThis.__weNextMesh = 1;

globalThis.localStorage = (function() {
    const stores = { screen: new Map(), global: new Map() };
    const store = (location) => location === 'global' ? stores.global : stores.screen;
    let changed = false;
    globalThis.__weLoadStorage = (text) => {
        const saved = JSON.parse(text);
        for (const place in stores) stores[place] = new Map(Object.entries(saved[place] || {}));
    };
    globalThis.__weTakeStorage = () => {
        if (!changed) return null;
        changed = false;
        return JSON.stringify({
            screen: Object.fromEntries(stores.screen),
            global: Object.fromEntries(stores.global),
        });
    };
    return {
        LOCATION_GLOBAL: 'global',
        LOCATION_SCREEN: 'screen',
        get(key, location) {
            const text = store(location).get(String(key));
            return text === undefined ? undefined : JSON.parse(text);
        },
        set(key, val, location) {
            const s = store(location), text = JSON.stringify(val);
            if (text === undefined) return;
            let size = text.length;
            for (const [k, v] of s) if (k !== String(key)) size += v.length;
            if (size > 100000) throw new Error('localStorage is full');
            s.set(String(key), text);
            changed = true;
        },
        delete(key, location) {
            const found = store(location).delete(String(key));
            changed = changed || found;
            return found;
        },
        clear(location) {
            store(location).clear();
            changed = true;
            return true;
        },
    };
})();

globalThis.MediaPlaybackEvent = {
    PLAYBACK_STOPPED: 0,
    PLAYBACK_PLAYING: 1,
    PLAYBACK_PAUSED: 2,
};

globalThis.IScene = { BEFORE: 'before', AFTER: 'after' };

globalThis.IMaterial = {
    BLEND_NORMAL: 'normal',
    BLEND_TRANSLUCENT: 'translucent',
    BLEND_ADDITIVE: 'additive',
};

const meshFormats = {
    position: 3,
    normal: 3,
    tangentSigned: 4,
    uv: 2,
    uvVec4: 4,
    color: 4,
};

const meshShapes = (config) => {
    if (Array.isArray(config)) return config;
    if (config && Array.isArray(config.shapes)) return config.shapes;
    return [config];
};

const sendMesh = (id, config, replace) => {
    const shapes = meshShapes(config);
    for (let i = 0; i < shapes.length; i++) {
        const shape = shapes[i];
        if (shape === undefined) continue;
        if (shape === null) {
            globalThis.__weMeshShape(id, i, 2, null, null, null, null);
            continue;
        }
        let vertices = shape.vertexBuffer;
        if (Array.isArray(vertices)) vertices = new Float32Array(vertices);
        let indices = shape.indexBuffer;
        if (indices && !(indices instanceof Uint32Array)) indices = new Uint32Array(indices);
        const format = shape.vertexFormat;
        if (format && !format.every((f) => Object.prototype.hasOwnProperty.call(meshFormats, f))) {
            throw new Error('unknown vertex format');
        }
        globalThis.__weMeshShape(
            id, i, replace ? 1 : 0,
            vertices || null,
            indices === null ? new Uint32Array(0) : indices || null,
            format ? format.join(',') : null,
            shape.material ? String(shape.material) : null
        );
    }
};

class IModelData {
    constructor(id) { this.__id = id; }
    applyData(shapes) { sendMesh(this.__id, shapes, false); }
    replaceData(shapes) { sendMesh(this.__id, shapes, true); }
}
IModelData.POSITION = 'position';
IModelData.NORMAL = 'normal';
IModelData.TANGENT_SIGNED = 'tangentSigned';
IModelData.UV = 'uv';
IModelData.UV_VEC4 = 'uvVec4';
IModelData.COLOR = 'color';
globalThis.IModelData = IModelData;

const __weMatMul = (a, b, side) => {
    const out = new Array(side * side).fill(0);
    for (let col = 0; col < side; col++) {
        for (let k = 0; k < side; k++) {
            const weight = b[col * side + k];
            for (let row = 0; row < side; row++) out[col * side + row] += a[k * side + row] * weight;
        }
    }
    return out;
};

const __weMatMulFlat = (out, outOffset, a, aOffset, b, bOffset) => {
    for (let col = 0; col < 4; col++) {
        const c = col * 4;
        const w0 = b[bOffset + c], w1 = b[bOffset + c + 1], w2 = b[bOffset + c + 2], w3 = b[bOffset + c + 3];
        for (let row = 0; row < 4; row++) {
            out[outOffset + c + row] = a[aOffset + row] * w0
                + a[aOffset + 4 + row] * w1
                + a[aOffset + 8 + row] * w2
                + a[aOffset + 12 + row] * w3;
        }
    }
};

const __weMatFromFlat = (array, offset) => {
    const out = new Array(16);
    for (let i = 0; i < 16; i++) out[i] = array[offset + i];
    return out;
};

const __weMatApply = (a, side, column) => {
    const out = new Array(side).fill(0);
    for (let col = 0; col < side; col++) {
        for (let row = 0; row < side; row++) out[row] += a[col * side + row] * column[col];
    }
    return out;
};

const __weMatMinor = (a, n, skipRow, skipCol) => {
    const out = [];
    for (let c = 0; c < n; c++) {
        if (c === skipCol) continue;
        for (let r = 0; r < n; r++) {
            if (r === skipRow) continue;
            out.push(a[c * n + r]);
        }
    }
    return out;
};

const __weMatDet = (a, n) => {
    if (n === 1) return a[0];
    if (n === 2) return a[0] * a[3] - a[1] * a[2];
    let det = 0;
    for (let r = 0; r < n; r++) {
        const term = a[r] * __weMatDet(__weMatMinor(a, n, r, 0), n - 1);
        det += (r % 2 === 0 ? 1 : -1) * term;
    }
    return det;
};

const __weMatInverse = (a, n) => {
    const det = __weMatDet(a, n);
    const inv = new Array(n * n).fill(0);
    for (let r = 0; r < n; r++) {
        for (let c = 0; c < n; c++) {
            const minor = __weMatDet(__weMatMinor(a, n, c, r), n - 1);
            inv[c * n + r] = ((c + r) % 2 === 0 ? 1 : -1) * minor / det;
        }
    }
    return inv;
};

const matMul = (a, b) => __weMatMul(a, b, 4);
const matInverse = (m) => __weMatInverse(m, 4);

const __weIdentityArray = (side) => {
    const out = new Array(side * side).fill(0);
    for (let i = 0; i < side; i++) out[i * side + i] = 1;
    return out;
};

const __weTurnArray = (side, k, radians) => {
    const first = (k + 1) % 3;
    const second = (k + 2) % 3;
    const c = Math.cos(radians), s = Math.sin(radians);
    const out = __weIdentityArray(side);
    out[first * side + first] = c;
    out[second * side + second] = c;
    out[first * side + second] = s;
    out[second * side + first] = -s;
    return out;
};

const __weDiagonalArray = (side, scales) => {
    const out = __weIdentityArray(side);
    for (let i = 0; i < scales.length; i++) out[i * side + i] = scales[i];
    return out;
};

const __weOffsetArray = (side, offset) => {
    const out = __weIdentityArray(side);
    for (let i = 0; i < offset.length; i++) out[(side - 1) * side + i] = offset[i];
    return out;
};

const __weAxisFactors = (v, length) => {
    const names = ['x', 'y', 'z'];
    const factors = [];
    for (let i = 0; i < length; i++) factors.push(typeof v === 'number' ? v : v[names[i]]);
    return factors;
};

const __weColumnVec3 = (array, side, c) => new Vec3(array[c * side], array[c * side + 1], array[c * side + 2]);

const __weDefineMatrix = (name, side) => {
    const count = side * side;
    const identity = __weIdentityArray(side);
    let Matrix = class {
        constructor(arg) {
            let elements = null;
            if (arg instanceof Matrix) elements = arg.m;
            else if (Array.isArray(arg)) elements = arg;
            else if (typeof arg === 'string') elements = arg.trim().split(/[\s,]+/).map(parseFloat);
            this.m = elements !== null && elements.length === count ? elements.slice() : identity.slice();
        }
    };
    Object.defineProperty(Matrix, 'name', { value: name, configurable: true });
    return Matrix;
};

const Mat3 = __weDefineMatrix('Mat3', 3);
const Mat4 = __weDefineMatrix('Mat4', 4);

const __weDefineMatrixCommon = (Matrix, side) => {
    __weDefine(Matrix.prototype, {
        add(other) { return new Matrix(this.m.map((value, i) => value + other.m[i])); },
        subtract(other) { return new Matrix(this.m.map((value, i) => value - other.m[i])); },
        copy() { return new Matrix(this); },
        equals(other) {
            return other instanceof Matrix && this.m.every((value, i) => Math.abs(value - other.m[i]) < 1e-5);
        },
        transpose() {
            const result = new Matrix();
            for (let col = 0; col < side; col++) {
                for (let row = 0; row < side; row++) result.m[col * side + row] = this.m[row * side + col];
            }
            return result;
        },
        determinant() { return __weMatDet(this.m, side); },
        inverse() { return new Matrix(__weMatInverse(this.m, side)); },
        toString() { return this.m.join(' '); },
        toConfigString() { return this.toString(); },
    });
    Object.defineProperty(Matrix, 'identity', {
        value() { return new Matrix(); },
        writable: true,
        configurable: true,
        enumerable: false,
    });
};

__weDefineMatrixCommon(Mat3, 3);
__weDefineMatrixCommon(Mat4, 4);

Object.defineProperties(Mat3, {
    fromTranslation: {
        value(v) { return new Mat3(__weOffsetArray(3, [v.x, v.y])); },
        writable: true, configurable: true, enumerable: false,
    },
    fromScale: {
        value(v) { return new Mat3(__weDiagonalArray(3, __weAxisFactors(v, 2))); },
        writable: true, configurable: true, enumerable: false,
    },
    fromRotation: {
        value(degrees) { return new Mat3(__weTurnArray(3, 2, degrees * __weDeg)); },
        writable: true, configurable: true, enumerable: false,
    },
    fromBasis: {
        value(right, up) { return new Mat3([right.x, right.y, 0, up.x, up.y, 0, 0, 0, 1]); },
        writable: true, configurable: true, enumerable: false,
    },
    fromMat4: {
        value(matrix) {
            const a = matrix.m;
            return new Mat3([a[0], a[1], a[2], a[4], a[5], a[6], a[8], a[9], a[10]]);
        },
        writable: true, configurable: true, enumerable: false,
    },
    compose: {
        value(translation, rotation, scale) {
            const placed = __weMatMul(__weOffsetArray(3, [translation.x, translation.y]),
                __weTurnArray(3, 2, rotation * __weDeg), 3);
            return new Mat3(__weMatMul(placed, __weDiagonalArray(3, __weAxisFactors(scale, 2)), 3));
        },
        writable: true, configurable: true, enumerable: false,
    },
});

__weDefine(Mat3.prototype, {
    right() { return __weColumnVec3(this.m, 3, 0); },
    up() { return __weColumnVec3(this.m, 3, 1); },
    forward() { return __weColumnVec3(this.m, 3, 2); },
    translation(v) {
        if (!(v instanceof Vec2)) return new Vec2(this.m[6], this.m[7]);
        this.m[6] = v.x;
        this.m[7] = v.y;
        return this;
    },
    angle() { return Math.atan2(this.m[0], -this.m[1]) * __weRad; },
    multiply(f) {
        if (f instanceof Mat3) return new Mat3(__weMatMul(this.m, f.m, 3));
        if (f instanceof Vec3) {
            const moved = __weMatApply(this.m, 3, [f.x, f.y, f.z]);
            return new Vec3(moved[0], moved[1], moved[2]);
        }
        if (typeof f === 'number') return new Mat3(this.m.map((value) => value * f));
    },
    translate(v) { return new Mat3(__weMatMul(this.m, __weOffsetArray(3, [v.x, v.y]), 3)); },
    rotate(degrees) { return new Mat3(__weMatMul(this.m, __weTurnArray(3, 2, degrees * __weDeg), 3)); },
    scale(v) { return new Mat3(__weMatMul(this.m, __weDiagonalArray(3, __weAxisFactors(v, 2)), 3)); },
    transformPoint(v) {
        const moved = __weMatApply(this.m, 3, [v.x, v.y, 1]);
        return new Vec2(moved[0], moved[1]);
    },
    transformDirection(v) {
        const moved = __weMatApply(this.m, 3, [v.x, v.y, 0]);
        return new Vec2(moved[0], moved[1]);
    },
    decompose() {
        const m = this.m;
        const length = Math.hypot(m[0], m[1]);
        const mirrored = m[0] * m[4] - m[1] * m[3] < 0;
        const xScale = mirrored ? -length : length;
        const rotation = xScale === 0 ? 0
            : Math.atan2(xScale < 0 ? -m[1] : m[1], xScale < 0 ? -m[0] : m[0]) * __weRad;
        return {
            translation: new Vec2(m[6], m[7]),
            rotation,
            scale: new Vec2(xScale, Math.hypot(m[3], m[4])),
        };
    },
});

Object.defineProperties(Mat4, {
    fromTranslation: {
        value(v) {
            let offset = [];
            if (v instanceof Vec3) offset = [v.x, v.y, v.z];
            else if (v instanceof Vec2) offset = [v.x, v.y];
            return new Mat4(__weOffsetArray(4, offset));
        },
        writable: true, configurable: true, enumerable: false,
    },
    fromScale: {
        value(v) { return new Mat4(__weDiagonalArray(4, __weAxisFactors(v, 3))); },
        writable: true, configurable: true, enumerable: false,
    },
    fromRotation: {
        value(degrees, axis) {
            const radians = degrees * __weDeg;
            const unit = axis.normalize();
            const u = [unit.x, unit.y, unit.z];
            const c = Math.cos(radians), s = Math.sin(radians), t = 1 - c;
            return new Mat4([
                t * u[0] * u[0] + c, t * u[0] * u[1] + s * u[2], t * u[0] * u[2] - s * u[1], 0,
                t * u[0] * u[1] - s * u[2], t * u[1] * u[1] + c, t * u[1] * u[2] + s * u[0], 0,
                t * u[0] * u[2] + s * u[1], t * u[1] * u[2] - s * u[0], t * u[2] * u[2] + c, 0,
                0, 0, 0, 1,
            ]);
        },
        writable: true, configurable: true, enumerable: false,
    },
    fromEuler: {
        value(x, y, z) {
            const angles = x instanceof Vec3 ? [x.x, x.y, x.z] : [x, y, z];
            let out = __weIdentityArray(4);
            for (let axis = 2; axis >= 0; axis--) {
                out = __weMatMul(out, __weTurnArray(4, axis, angles[axis] * __weDeg), 4);
            }
            return new Mat4(out);
        },
        writable: true, configurable: true, enumerable: false,
    },
    fromBasis: {
        value(right, up, forward) {
            return new Mat4([
                right.x, right.y, right.z, 0,
                up.x, up.y, up.z, 0,
                forward.x, forward.y, forward.z, 0,
                0, 0, 0, 1,
            ]);
        },
        writable: true, configurable: true, enumerable: false,
    },
    lookAt: {
        value(eye, center, up) {
            const ahead = eye.multiply(-1).add(center).normalize();
            const side = ahead.cross(up).normalize();
            const above = side.cross(ahead);
            return new Mat4([
                side.x, above.x, -ahead.x, 0,
                side.y, above.y, -ahead.y, 0,
                side.z, above.z, -ahead.z, 0,
                -side.dot(eye), -above.dot(eye), ahead.dot(eye), 1,
            ]);
        },
        writable: true, configurable: true, enumerable: false,
    },
    compose: {
        value(translation, rotation, scale) {
            const placed = __weMatMul(Mat4.fromTranslation(translation).m, Mat4.fromEuler(rotation).m, 4);
            return new Mat4(__weMatMul(placed, __weDiagonalArray(4, __weAxisFactors(scale, 3)), 4));
        },
        writable: true, configurable: true, enumerable: false,
    },
});

__weDefine(Mat4.prototype, {
    translation(v) {
        if (!(v instanceof Vec3 || v instanceof Vec2)) return __weColumnVec3(this.m, 4, 3);
        this.m[12] = v.x;
        this.m[13] = v.y;
        this.m[14] = v instanceof Vec3 ? v.z : 0;
        return this;
    },
    right() { return __weColumnVec3(this.m, 4, 0); },
    up() { return __weColumnVec3(this.m, 4, 1); },
    forward() { return __weColumnVec3(this.m, 4, 2); },
    multiply(f) {
        if (f instanceof Mat4) return new Mat4(__weMatMul(this.m, f.m, 4));
        if (f instanceof Vec4) {
            const moved = __weMatApply(this.m, 4, [f.x, f.y, f.z, f.w]);
            return new Vec4(moved[0], moved[1], moved[2], moved[3]);
        }
        if (typeof f === 'number') return new Mat4(this.m.map((value) => value * f));
    },
    translate(v) {
        const offset = [v.x, v.y, v instanceof Vec2 ? 0 : v.z];
        return new Mat4(__weMatMul(this.m, __weOffsetArray(4, offset), 4));
    },
    rotate(degrees, axis) { return this.multiply(Mat4.fromRotation(degrees, axis)); },
    scale(v) { return new Mat4(__weMatMul(this.m, __weDiagonalArray(4, __weAxisFactors(v, 3)), 4)); },
    transformPoint(v) {
        const m = this.m;
        return new Vec3(
            m[0] * v.x + m[4] * v.y + m[8] * v.z + m[12],
            m[1] * v.x + m[5] * v.y + m[9] * v.z + m[13],
            m[2] * v.x + m[6] * v.y + m[10] * v.z + m[14]);
    },
    transformDirection(v) {
        const m = this.m;
        return new Vec3(
            m[0] * v.x + m[4] * v.y + m[8] * v.z,
            m[1] * v.x + m[5] * v.y + m[9] * v.z,
            m[2] * v.x + m[6] * v.y + m[10] * v.z);
    },
    extractEuler() {
        const m = this.m;
        const yaw = Math.atan2(m[1], m[0]);
        const pitch = Math.atan2(-m[2], Math.hypot(m[6], m[10]));
        const rest = __weMatMul(__weTurnArray(4, 2, -yaw), m, 4);
        const roll = Math.atan2(-rest[9], rest[5]);
        return new Vec3(roll * __weRad, pitch * __weRad, yaw * __weRad);
    },
    normalMatrix() { return Mat3.fromMat4(this).inverse().transpose(); },
    decompose() {
        const m = this.m;
        const scales = [];
        for (let col = 0; col < 3; col++) scales.push(Math.hypot(m[col * 4], m[col * 4 + 1], m[col * 4 + 2]));
        const upper = [m[0], m[1], m[2], m[4], m[5], m[6], m[8], m[9], m[10]];
        if (__weMatDet(upper, 3) < 0) scales[0] = -scales[0];
        const rotation = new Mat4(this);
        for (let column = 0; column < 3; column++) {
            if (scales[column] === 0) continue;
            for (let row = 0; row < 3; row++) rotation.m[column * 4 + row] /= scales[column];
        }
        rotation.m[12] = 0;
        rotation.m[13] = 0;
        rotation.m[14] = 0;
        return {
            translation: new Vec3(m[12], m[13], m[14]),
            rotation: rotation.extractEuler(),
            scale: new Vec3(scales[0], scales[1], scales[2]),
        };
    },
});

globalThis.Mat3 = Mat3;
globalThis.Mat4 = Mat4;
globalThis.__WEMat3 = Mat3;
globalThis.__WEMat4 = Mat4;

const __weIdentity4 = () => __weIdentityArray(4);
const __weIdentity4Static = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];

const __weMatFinite = (m) => {
    if (!Array.isArray(m) || m.length !== 16) return false;
    for (let i = 0; i < 16; i++) if (!Number.isFinite(m[i])) return false;
    return true;
};

const __weInvertFinite = (m) => {
    const inv = __weMatInverse(m, 4);
    return __weMatFinite(inv) ? inv : null;
};

const __weVec3Parts = (v) => {
    if (typeof v === 'number') return [v, v, v];
    if (typeof v === 'string') {
        const parts = v.trim().split(/[\s,]+/).map(parseFloat);
        const n = (x) => Number.isFinite(x) ? x : 0;
        return [n(parts[0]), n(parts[1]), n(parts[2])];
    }
    if (v === null || typeof v !== 'object') return [0, 0, 0];
    const n = (x) => typeof x === 'number' && Number.isFinite(x) ? x : 0;
    return [n(v.x), n(v.y), n(v.z)];
};

const __weFiniteVector = (v) => {
    if (!(v instanceof Vec3)) return __weVec3Parts(v);
    return Number.isFinite(v.x) && Number.isFinite(v.y) && Number.isFinite(v.z) ? [v.x, v.y, v.z] : null;
};

const __weAssignVector = (layer, field, value, moves) => {
    const next = value instanceof Vec3 ? value : new Vec3(value);
    const current = layer[field];
    if (Object.is(current.x, next.x) && Object.is(current.y, next.y) && Object.is(current.z, next.z)) return;
    current.x = next.x;
    current.y = next.y;
    current.z = next.z;
    if (moves) __weTransformRev++;
};

const __weMatrixParts = (v) => {
    if (v !== null && typeof v === 'object' && v.m !== undefined && v.m.length === 16) {
        return Array.prototype.slice.call(v.m).map(Number);
    }
    if (Array.isArray(v) && v.length === 16) return v.slice().map(Number);
    return null;
};

const __weColumnNorm = (m, column) => Math.hypot(m[column * 4], m[column * 4 + 1], m[column * 4 + 2]);

const localMatrixOf = (layer, unscaled) => {
    const o = layer.__origin, s = layer.__scale, a = layer.__angles, d = Math.PI / 180;
    const sxv = unscaled ? 1 : s.x, syv = unscaled ? 1 : s.y, szv = unscaled ? 1 : s.z;
    const sx = Math.sin(a.x * d), cx = Math.cos(a.x * d);
    const sy = Math.sin(a.y * d), cy = Math.cos(a.y * d);
    const sz = Math.sin(a.z * d), cz = Math.cos(a.z * d);
    return [
        cz * cy * sxv, sz * cy * sxv, -sy * sxv, 0,
        (cz * sy * sx - sz * cx) * syv, (sz * sy * sx + cz * cx) * syv, cy * sx * syv, 0,
        (cz * sy * cx + sz * sx) * szv, (sz * sy * cx - cz * sx) * szv, cy * cx * szv, 0,
        o.x, o.y, o.z, 1,
    ];
};

const localMatrix = (layer) => localMatrixOf(layer, false);

const __weAttachmentRefIndex = (list, ref) => {
    if (!Array.isArray(list)) return -1;
    if (typeof ref === 'string') {
        for (let i = 0; i < list.length; i++) if (list[i].name === ref) return i;
        return -1;
    }
    if (typeof ref === 'number' && Number.isInteger(ref) && ref >= 0 && ref < list.length) return ref;
    return -1;
};

const __weMarkBoneUsed = (layer) => {
    if (!layer.__boneUsed) {
        layer.__boneUsed = true;
        globalThis.__weBoneUsedList.push(layer);
    }
};
const __weBoneIndexOf = (layer, ref) => {
    __weMarkBoneUsed(layer);
    if (typeof ref === 'number') {
        if (!Number.isFinite(ref)) return -1;
        const index = Math.trunc(ref);
        return index >= 0 && index < layer.__boneCount ? index : -1;
    }
    const list = layer.__bones || [];
    if (typeof ref === 'string') {
        if (ref === '') return -1;
        for (let i = 0; i < list.length; i++) if (list[i].name === ref) return i;
        return -1;
    }
    const n = Number(ref);
    if (!Number.isFinite(n) || n < -2147483648 || n > 2147483647) return -1;
    const index = Math.trunc(n);
    return index >= 0 && index < layer.__boneCount ? index : -1;
};

const __weFiniteNumber = (v) => {
    if (typeof v === 'number') return Number.isFinite(v) ? v : undefined;
    if (typeof v === 'boolean') return v ? 1 : 0;
    if (typeof v === 'string') {
        if (v.trim() === '') return undefined;
        const parsed = Number(v);
        return Number.isFinite(parsed) ? parsed : undefined;
    }
    return undefined;
};

const __weBoneOrder = (parents) => {
    const n = parents.length;
    const visited = new Uint8Array(n);
    const order = new Array(n);
    const stack = [];
    let count = 0;
    for (let i = 0; i < n; i++) {
        if (visited[i]) continue;
        let cur = i;
        stack.length = 0;
        while (cur >= 0 && cur < n && !visited[cur]) {
            visited[cur] = 1;
            stack.push(cur);
            const p = parents[cur];
            if (p === cur) break;
            cur = p;
        }
        while (stack.length > 0) order[count++] = stack.pop();
    }
    order.length = count;
    return order;
};

const __weResetBoneState = (layer) => {
    layer.__boneRev = 0;
    layer.__boneFlushedRev = 0;
    layer.__boneStamps.fill(0);
    layer.__boneLocalStamps.fill(0);
    layer.__boneMaxStamps.fill(0);
    layer.__boneWriteCount = 0;
    layer.__boneWriteSlots.fill(-1);
};

const __weAllocBones = (layer, count) => {
    layer.__boneCount = count;
    layer.__boneParents = Array.from({ length: count }, (_, i) => {
        const info = layer.__bones[i];
        return info && Number.isFinite(Number(info.parent)) ? Number(info.parent) | 0 : -1;
    });
    layer.__boneOrder = __weBoneOrder(layer.__boneParents);
    layer.__boneLocals = new Float64Array(count * 16);
    layer.__boneWorlds = new Float64Array(count * 16);
    layer.__boneStamps = new Uint32Array(count);
    layer.__boneLocalStamps = new Uint32Array(count);
    layer.__boneMaxStamps = new Uint32Array(count);
    layer.__boneWriteData = new Float64Array(count * 36);
    layer.__boneWriteSlots = new Int32Array(count * 2);
    __weResetBoneState(layer);
};

const __weInitBones = (layer, count) => {
    __weAllocBones(layer, count);
    for (let i = 0; i < count; i++) {
        const info = layer.__bones[i];
        const local = info && Array.isArray(info.local) && info.local.length === 16 ? info.local : __weIdentity4Static;
        layer.__boneLocals.set(local, i * 16);
    }
    for (const i of layer.__boneOrder) __weUpdateBoneWorld(layer, i);
    __weBoneWorldEpoch++;
};

const __weUpdateBoneWorld = (layer, bone) => {
    const parent = layer.__boneParents[bone];
    const worlds = layer.__boneWorlds;
    const locals = layer.__boneLocals;
    const base = bone * 16;
    if (parent >= 0 && parent < layer.__boneCount && parent !== bone) {
        __weMatMulFlat(worlds, base, worlds, parent * 16, locals, base);
    } else {
        for (let i = 0; i < 16; i++) worlds[base + i] = locals[base + i];
    }
};

const __weMarkBoneLocal = (layer, bone) => {
    layer.__boneRev = (layer.__boneRev + 1) >>> 0;
    if (layer.__boneRev === 0) layer.__boneRev = 1;
    layer.__boneLocalStamps[bone] = layer.__boneRev;
    __weBoneWorldEpoch++;
};

const __weEnsureBoneWorld = (layer, bone) => {
    const stamps = layer.__boneStamps;
    if (!(bone >= 0 && bone < layer.__boneCount)) return;
    const n = layer.__boneCount;
    const parents = layer.__boneParents;
    const localStamps = layer.__boneLocalStamps;
    const chain = layer.__boneChain;
    chain.length = 0;
    let cur = bone;
    let steps = 0;
    while (cur >= 0 && cur < n && steps++ <= n) {
        chain.push(cur);
        const p = parents[cur];
        if (p === cur) break;
        cur = p;
    }
    let maxStamp = 0;
    let changed = false;
    for (let k = chain.length - 1; k >= 0; k--) {
        const i = chain[k];
        const localStamp = localStamps[i];
        if (localStamp > maxStamp) maxStamp = localStamp;
        if (stamps[i] < maxStamp) {
            __weUpdateBoneWorld(layer, i);
            stamps[i] = maxStamp;
            changed = true;
        }
    }
    if (changed) __weBoneWorldEpoch++;
};

const __weFlushBoneWorlds = (layer) => {
    const stamps = layer.__boneStamps;
    if (layer.__boneFlushedRev === layer.__boneRev) return;
    const n = layer.__boneCount;
    const parents = layer.__boneParents;
    const order = layer.__boneOrder;
    const localStamps = layer.__boneLocalStamps;
    const maxStamps = layer.__boneMaxStamps;
    let changed = false;
    for (let k = 0; k < order.length; k++) {
        const i = order[k];
        const p = parents[i];
        let maxStamp = localStamps[i];
        if (p >= 0 && p < n && p !== i && maxStamps[p] > maxStamp) maxStamp = maxStamps[p];
        maxStamps[i] = maxStamp;
        if (stamps[i] < maxStamp) {
            __weUpdateBoneWorld(layer, i);
            stamps[i] = maxStamp;
            changed = true;
        }
    }
    if (changed) __weBoneWorldEpoch++;
    layer.__boneFlushedRev = layer.__boneRev;
};

const __weStoreBoneWrite = (layer, bone, local, source, offset) => {
    const data = layer.__boneWriteData;
    const slots = layer.__boneWriteSlots;
    let count = layer.__boneWriteCount;
    const flag = local ? 1 : 0;
    const key = bone * 2 + flag;
    const found = slots[key];
    if (found >= 0) {
        for (let i = found + 1; i < count; i++) {
            const src = i * 18;
            const dst = src - 18;
            for (let j = 0; j < 18; j++) data[dst + j] = data[src + j];
            slots[data[dst] * 2 + data[dst + 1]] = i - 1;
        }
        count--;
    }
    const off = count * 18;
    data[off] = bone;
    data[off + 1] = flag;
    for (let i = 0; i < 16; i++) data[off + 2 + i] = source[offset + i];
    slots[key] = count;
    layer.__boneWriteCount = count + 1;
};

const __weRecordBoneWrite = (layer, bone, local, matrix) => {
    if (!(bone >= 0 && bone < layer.__boneCount)) return false;
    if (!__weMatFinite(matrix)) return false;
    const base = bone * 16;
    if (local) {
        layer.__boneLocals.set(matrix, base);
        __weMarkBoneLocal(layer, bone);
        __weStoreBoneWrite(layer, bone, true, matrix, 0);
    } else {
        __weFlushBoneWorlds(layer);
        layer.__boneWorlds.set(matrix, base);
        __weBoneWorldEpoch++;
        __weStoreBoneWrite(layer, bone, false, matrix, 0);
    }
    return true;
};

const __weBoneWorldArray = (layer, bone) => {
    if (bone >= 0 && bone < layer.__boneCount) return __weMatFromFlat(layer.__boneWorlds, bone * 16);
    return __weIdentity4Static;
};

const __weAttachScratch = new Array(16);
const __weLayerAttachmentMatrix = (layer, ref) => {
    __weMarkBoneUsed(layer);
    const world = worldMatrix(layer);
    const index = __weAttachmentRefIndex(layer.__boneAttachments, ref);
    if (index < 0) return new Mat4(world);
    const att = layer.__boneAttachments[index];
    const bone = att.bone | 0;
    __weEnsureBoneWorld(layer, bone);
    const out = new Mat4();
    if (bone >= 0 && bone < layer.__boneCount) {
        const worlds = layer.__boneWorlds;
        __weMatMulFlat(__weAttachScratch, 0, worlds, bone * 16, att.local, 0);
    } else {
        __weMatMulFlat(__weAttachScratch, 0, __weIdentity4Static, 0, att.local, 0);
    }
    __weMatMulFlat(out.m, 0, world, 0, __weAttachScratch, 0);
    return out;
};

const __weRotateToward = (layer, desired, maxDegrees) => {
    if (!(maxDegrees > 0)) return;
    const currentAngles = layer.__angles;
    const current = Mat4.fromEuler(currentAngles.x, currentAngles.y, currentAngles.z);
    const target = Mat4.fromEuler(desired.x, desired.y, desired.z);
    const relative = __weMatMul(target.m, __weMatInverse(current.m, 4), 4);
    const trace = relative[0] + relative[5] + relative[10];
    const angle = Math.acos(Math.max(-1, Math.min(1, (trace - 1) * 0.5)));
    if (!(angle > 1e-7) || angle <= maxDegrees * __weDeg) {
        layer.angles = new Vec3(desired.x, desired.y, desired.z);
        return;
    }
    let ax = 0, ay = 0, az = 0;
    if (Math.PI - angle < 1e-4) {
        ax = Math.sqrt(Math.max(0, (relative[0] + 1) * 0.5));
        ay = Math.sqrt(Math.max(0, (relative[5] + 1) * 0.5));
        az = Math.sqrt(Math.max(0, (relative[10] + 1) * 0.5));
        if (relative[0] > relative[5] && relative[0] > relative[10]) {
            if (relative[1] + relative[4] < 0) ay = -ay;
            if (relative[2] + relative[8] < 0) az = -az;
        } else if (relative[5] > relative[10]) {
            if (relative[1] + relative[4] < 0) ax = -ax;
            if (relative[6] + relative[9] < 0) az = -az;
        } else {
            if (relative[2] + relative[8] < 0) ax = -ax;
            if (relative[6] + relative[9] < 0) ay = -ay;
        }
        const len = Math.hypot(ax, ay, az) || 1;
        ax /= len; ay /= len; az /= len;
    } else {
        const s = 2 * Math.sin(angle);
        ax = (relative[6] - relative[9]) / s;
        ay = (relative[8] - relative[2]) / s;
        az = (relative[1] - relative[4]) / s;
        const len = Math.hypot(ax, ay, az) || 1;
        ax /= len; ay /= len; az /= len;
    }
    const partial = Mat4.fromRotation(maxDegrees, new Vec3(ax, ay, az));
    const next = new Mat4(__weMatMul(partial.m, current.m, 4));
    layer.angles = next.extractEuler();
};

const __weTurnLayerToward = (layer, target, up, yawOnly, smooth, turnSpeed) => {
    let direction = new Vec3(__weVec3Parts(target)).subtract(new Vec3(__weVec3Parts(layer.__origin)));
    const upVector = up === undefined ? new Vec3(0, 1, 0) : new Vec3(__weVec3Parts(up));
    if (yawOnly) direction = direction.subtract(upVector.multiply(direction.dot(upVector)));
    if (direction.dot(direction) <= 1.1920928955078125e-7) return;
    let forward = direction.normalize();
    if (layer.__isCamera) forward = forward.multiply(-1);
    const right = upVector.cross(forward).normalize();
    const above = forward.cross(right).normalize();
    const desired = Mat4.fromBasis(right, above, forward).extractEuler();
    if (!smooth) {
        layer.angles = desired;
        return;
    }
    const speed = typeof turnSpeed === 'number' && Number.isFinite(turnSpeed) ? turnSpeed : 360;
    const dt = typeof globalThis.engine.frametime === 'number' && Number.isFinite(globalThis.engine.frametime)
        ? Math.max(0, globalThis.engine.frametime) : 0;
    __weRotateToward(layer, desired, Math.max(0, speed) * dt);
};

const __weTransformAttachmentToTexture = (receiver, targetRef, attachmentRef) => {
    const target = findLayer(targetRef);
    if (!target) return null;
    const size = receiver.size;
    if (!size || !(size.x > 0) || !(size.y > 0)) return null;
    const width = size.x, height = size.y;
    const noIntersection = [0.5 - 0.5 / width, 0.5 + 0.5 / height];
    const collapsed = () => new Mat3([
        0, 0, 0,
        0, 0, 0,
        noIntersection[0], noIntersection[1], 1,
    ]);
    const receiverWorld = worldMatrix(receiver);
    const invReceiver = __weInvertFinite(receiverWorld);
    if (!invReceiver) return collapsed();
    const index = __weAttachmentRefIndex(target.__boneAttachments, attachmentRef);
    let targetPose;
    if (index >= 0) {
        const att = target.__boneAttachments[index];
        const bone = att.bone | 0;
        __weMarkBoneUsed(target);
        __weEnsureBoneWorld(target, bone);
        const boneWorld = __weBoneWorldArray(target, bone);
        targetPose = matMul(worldMatrix(target), matMul(boneWorld, att.local));
    } else {
        targetPose = worldMatrix(target);
    }
    if (!__weMatFinite(targetPose) || !targetPose.every(Number.isFinite)) return collapsed();
    const camera = cameraState.current;
    const perspective = Boolean(cameraState.perspective);
    const eye = [camera.eye.x, camera.eye.y, camera.eye.z];
    const center = [camera.center.x, camera.center.y, camera.center.z];
    const forward = [center[0] - eye[0], center[1] - eye[1], center[2] - eye[2]];
    const epsilon = 1.1920928955078125e-7;
    const project = (x) => {
        const world = __weMatApply(targetPose, 4, [x, 0, 0, 1]);
        const worldPoint = [world[0], world[1], world[2]];
        if (!worldPoint.every(Number.isFinite)) return noIntersection;
        let origin = worldPoint;
        let direction = forward;
        if (perspective) {
            origin = eye;
            direction = [worldPoint[0] - eye[0], worldPoint[1] - eye[1], worldPoint[2] - eye[2]];
        }
        const directionLength = Math.hypot(direction[0], direction[1], direction[2]);
        if (!(directionLength > 0) || !Number.isFinite(directionLength)) return noIntersection;
        const originLocal = __weMatApply(invReceiver, 4, [origin[0], origin[1], origin[2], 1]);
        const dirLocal = __weMatApply(invReceiver, 4, [direction[0], direction[1], direction[2], 0]);
        if (!originLocal.every(Number.isFinite) || !dirLocal.every(Number.isFinite)) return noIntersection;
        if (!(Math.abs(dirLocal[2]) > epsilon * directionLength)) return noIntersection;
        const t = -originLocal[2] / dirLocal[2];
        const px = originLocal[0] + t * dirLocal[0];
        const py = originLocal[1] + t * dirLocal[1];
        if (!Number.isFinite(px) || !Number.isFinite(py)) return noIntersection;
        return [0.5 + (px - 0.5) / width, 0.5 - (py - 0.5) / height];
    };
    const origin = project(0);
    const axis = project(100);
    let dx = axis[0] - origin[0];
    let dy = axis[1] - origin[1];
    const length = Math.hypot(dx, dy);
    if (length > epsilon) {
        dx /= length;
        dy /= length;
    } else {
        dx = 0;
        dy = 0;
    }
    return new Mat3([
        dx, dy, 0,
        dy, -dx, 0,
        origin[0], origin[1], 1,
    ]);
};

const layerAttachmentWorld = (layer, layerWorld, ref, unscaled) => {
    const list = layer.__boneAttachments;
    const index = __weAttachmentRefIndex(list, ref);
    if (index < 0) return null;
    const att = list[index];
    const bone = att.bone | 0;
    let boneWorld = __weIdentity4Static;
    if (layer.__boneWorlds && bone >= 0 && bone < layer.__boneCount) {
        __weMarkBoneUsed(layer);
        __weEnsureBoneWorld(layer, bone);
        boneWorld = __weBoneWorldArray(layer, bone);
    }
    return matMul(layerWorld, matMul(boneWorld, att.local));
};

const layerWorldMatrix = (layer, seen, unscaled) => {
    const mark = seen || [];
    if (mark.indexOf(layer) >= 0) return localMatrixOf(layer, unscaled);
    mark.push(layer);
    let frame = __weIdentity4();
    if (layer.__parent) {
        const parentWorld = layerWorldMatrix(layer.__parent, mark, unscaled);
        frame = parentWorld;
        if (layer.__attachment !== null && layer.__attachment !== undefined) {
            const attached = layerAttachmentWorld(layer.__parent, parentWorld, layer.__attachment, unscaled);
            if (attached) frame = attached;
        }
    }
    mark.pop();
    return matMul(frame, localMatrixOf(layer, unscaled));
};

const __weLayerBoneDependent = (layer) => {
    if (layer.__boneDepRev === __weTransformRev) return layer.__boneDep;
    let node = layer;
    let dependent = false;
    let steps = 0;
    while (node && node.__parent && steps++ < 256) {
        if (node.__attachment !== null && node.__attachment !== undefined) {
            dependent = true;
            break;
        }
        node = node.__parent;
    }
    layer.__boneDep = dependent;
    layer.__boneDepRev = __weTransformRev;
    return dependent;
};

const __weWorldVisiting = [];
const __weCachedWorld = (layer) => {
    const dependent = __weLayerBoneDependent(layer);
    if (layer.__worldCache
        && layer.__worldCacheRev === __weTransformRev
        && (!dependent || layer.__worldCacheBoneRev === __weBoneWorldEpoch)) {
        return layer.__worldCache;
    }
    if (__weWorldVisiting.indexOf(layer) >= 0) return localMatrixOf(layer, false);
    __weWorldVisiting.push(layer);
    let result;
    const parent = layer.__parent;
    if (parent) {
        let frame = __weCachedWorld(parent);
        if (layer.__attachment !== null && layer.__attachment !== undefined) {
            const attached = layerAttachmentWorld(parent, frame, layer.__attachment, false);
            if (attached) frame = attached;
        }
        result = matMul(frame, localMatrixOf(layer, false));
    } else {
        result = localMatrixOf(layer, false);
    }
    __weWorldVisiting.pop();
    layer.__worldCache = result;
    layer.__worldCacheRev = __weTransformRev;
    layer.__worldCacheBoneRev = __weBoneWorldEpoch;
    return result;
};

const worldMatrix = (layer) => {
    __weWorldVisiting.length = 0;
    return __weCachedWorld(layer);
};

const matInverseFinite = (m) => __weInvertFinite(m);

const setFromMatrix = (layer, m) => {
    const decomposed = new Mat4(m).decompose();
    layer.origin = decomposed.translation;
    layer.scale = decomposed.scale;
    layer.angles = decomposed.rotation;
};

const __weKeepWorldUnderParent = (layer, parent, oldParent, oldAttachment) => {
    const identity = __weIdentity4();
    const oldWorld = worldMatrix(layer);
    const parentFrame = parent ? worldMatrix(parent) : identity;
    const parentRotation = parent ? layerWorldMatrix(parent, undefined, true) : identity;
    if (!__weMatFinite(oldWorld) || !__weMatFinite(parentFrame) || !__weMatFinite(parentRotation)) return false;
    if (Math.abs(__weMatDet(parentFrame, 4)) < 1e-12 || Math.abs(__weMatDet(parentRotation, 4)) < 1e-12) return false;
    const parentInv = __weInvertFinite(parentFrame);
    const parentRotationInv = __weInvertFinite(parentRotation);
    if (!parentInv || !parentRotationInv) return false;
    const local = matMul(parentInv, oldWorld);
    const oldUnscaled = layerWorldMatrix(layer, undefined, true);
    const unscaled = matMul(parentRotationInv, oldUnscaled);
    if (!__weMatFinite(local) || !__weMatFinite(unscaled)) return false;
    const zRad = Math.atan2(unscaled[1], unscaled[0]);
    const yRad = Math.atan2(-unscaled[2], Math.hypot(unscaled[6], unscaled[10]));
    const sinZ = Math.sin(zRad), cosZ = Math.cos(zRad);
    const xRad = Math.atan2(sinZ * unscaled[8] - cosZ * unscaled[9],
        cosZ * unscaled[5] - sinZ * unscaled[4]);
    const angles = new Vec3(xRad * __weRad, yRad * __weRad, zRad * __weRad);
    const oldParentFrame = oldParent ? worldMatrix(oldParent) : identity;
    let oldUnit = oldParentFrame;
    if (oldAttachment !== null && oldAttachment !== undefined) {
        const attached = layerAttachmentWorld(oldParent, oldParentFrame, oldAttachment, false);
        if (attached) oldUnit = attached;
    }
    const oldRotation = Mat4.fromEuler(layer.__angles.x, layer.__angles.y, layer.__angles.z).m;
    oldUnit = matMul(oldUnit, oldRotation);
    const newRotation = Mat4.fromEuler(angles.x, angles.y, angles.z).m;
    const newUnit = matMul(parentFrame, newRotation);
    const scales = [];
    for (let axis = 0; axis < 3; axis++) {
        const oldNorm = __weColumnNorm(oldUnit, axis);
        const denominator = __weColumnNorm(newUnit, axis);
        const divisor = denominator > 1.1920928955078125e-7 ? denominator : 1.0;
        scales.push(layer.__scale[['x', 'y', 'z'][axis]] * oldNorm / divisor);
    }
    if (!scales.every(Number.isFinite)) return false;
    layer.origin = new Vec3(local[12], local[13], local[14]);
    layer.scale = new Vec3(scales[0], scales[1], scales[2]);
    layer.angles = angles;
    return true;
};

const findLayer = (ref) => {
    if (ref === undefined || ref === null) return null;
    const list = globalThis.__weLayerList;
    if (typeof ref === 'object') return globalThis.__weLayers.get(ref.__key) === ref ? ref : null;
    if (typeof ref === 'number') return list[ref] || null;
    const text = String(ref);
    for (let i = 0; i < list.length; i++) if (list[i].name === text) return list[i];
    for (let i = 0; i < list.length; i++) if (list[i].__id === text) return list[i];
    return null;
};

const placeLayer = (layer, index) => {
    const list = globalThis.__weLayerList;
    const from = list.indexOf(layer);
    if (from >= 0) list.splice(from, 1);
    const at = Math.max(0, Math.min(list.length, Math.floor(Number(index) || 0)));
    list.splice(at, 0, layer);
    if (at !== from) globalThis.__weOrderChanged = true;
};

const layerDefaults = {
    origin: [0, 0, 0],
    scale: [1, 1, 1],
    angles: [0, 0, 0],
    alpha: 1,
    visible: true,
    color: [1, 1, 1],
    text: '',
};

const cameraState = {
    perspective: false,
    initial: { eye: new Vec3(0, 0, 1), center: new Vec3(0, 0, 0), up: new Vec3(0, 1, 0) },
    current: { eye: new Vec3(0, 0, 1), center: new Vec3(0, 0, 0), up: new Vec3(0, 1, 0) },
    pending: null,
};
globalThis.__weSetInitialCameraTransforms = function(json) {
    const p = JSON.parse(json);
    const t = {
        eye: new Vec3(p.eye[0], p.eye[1], p.eye[2]),
        center: new Vec3(p.center[0], p.center[1], p.center[2]),
        up: new Vec3(p.up[0], p.up[1], p.up[2]),
    };
    cameraState.initial = t;
    cameraState.current = {
        eye: t.eye.copy(),
        center: t.center.copy(),
        up: t.up.copy(),
    };
};
globalThis.__weSetCameraPerspective = function(perspective) {
    cameraState.perspective = Boolean(perspective);
};
globalThis.__weTakeCameraTransforms = function() {
    const p = cameraState.pending;
    cameraState.pending = null;
    return p;
};

globalThis.__weScene = {
    ambientColor: new Vec3(1, 1, 1),
    skylightColor: new Vec3(1, 1, 1),
    clearColor: new Vec3(0, 0, 0),
    bloomStrength: 2.0,
    bloomThreshold: 0.65,
    fov: 50.0,
    camerashake: false,
    getLayer(ref) { return findLayer(ref); },
    getLayerByID(id) {
        const text = String(id);
        return globalThis.__weLayerList.find((l) => l.__id === text) || null;
    },
    getInitialLayer(ref) { return findLayer(ref); },
    getInitialLayerConfig(ref) {
        const layer = findLayer(ref);
        return layer && layer.__config ? copyLayerConfig(layer.__config) : null;
    },
    getLayerCount() { return globalThis.__weLayerList.length; },
    getLayerIndex(ref) {
        const layer = findLayer(ref);
        return layer ? globalThis.__weLayerList.indexOf(layer) : -1;
    },
    enumerateLayers() { return globalThis.__weLayerList.slice(); },
    getCameraTransforms() {
        const c = cameraState.current;
        return { eye: c.eye.copy(), center: c.center.copy(), up: c.up.copy() };
    },
    getInitialCameraTransforms() {
        const c = cameraState.initial;
        return { eye: c.eye.copy(), center: c.center.copy(), up: c.up.copy() };
    },
    setCameraTransforms(t) {
        if (!t) return;
        const xyz = (v) => {
            if (v instanceof Vec3) return [v.x, v.y, v.z];
            if (Array.isArray(v)) return [Number(v[0]) || 0, Number(v[1]) || 0, Number(v[2]) || 0];
            if (v && typeof v === 'object') return [Number(v.x) || 0, Number(v.y) || 0, Number(v.z) || 0];
            return [0, 0, 0];
        };
        const e = xyz(t.eye), c = xyz(t.center), u = xyz(t.up);
        cameraState.current = { eye: new Vec3(e[0], e[1], e[2]), center: new Vec3(c[0], c[1], c[2]), up: new Vec3(u[0], u[1], u[2]) };
        cameraState.pending = JSON.stringify({ eye: e, center: c, up: u });
    },
    createModelData(config) {
        const id = globalThis.__weNextMesh++;
        sendMesh(id, config, true);
        return new IModelData(id);
    },
    destroyModelData(data) {
        if (data instanceof IModelData) globalThis.__weMeshDrop(data.__id);
    },
    createLayer(config, index) {
        let c = config === undefined ? { solid: true } : config;
        if (typeof c === 'string') {
            c = c.startsWith('particles/') ? { particle: c } : c.endsWith('.mdl') ? { model: c } : { image: c };
        } else if (c instanceof IModelData) {
            c = { model: c };
        }
        if (!c || typeof c !== 'object') return null;
        const list = globalThis.__weLayerList;
        let at = list.length;
        if (index === 'before' || index === 'after') {
            const own = list.indexOf(globalThis.__weCurrentLayer);
            if (own < 0) return null;
            at = own + (index === 'after' ? 1 : 0);
        } else if (index !== undefined) {
            at = index;
        }
        const key = globalThis.__weNextKey++;
        const vec = (v, def) => {
            if (v === undefined || v === null) return def;
            const r = new Vec3(v);
            return [r.x, r.y, r.z];
        };
        const layer = globalThis.__weRegisterLayer({
            key: key,
            name: c.name === undefined ? '' : String(c.name),
            origin: vec(c.origin, layerDefaults.origin),
            scale: vec(c.scale, layerDefaults.scale),
            angles: vec(c.angles, layerDefaults.angles),
            alpha: c.alpha === undefined ? 1 : Number(c.alpha),
            visible: c.visible === undefined ? true : Boolean(c.visible),
            color: vec(c.color, layerDefaults.color),
            text: c.text === undefined ? '' : String(c.text),
        });
        const mesh = c.model instanceof IModelData ? c.model.__id : null;
        const object = {};
        for (const k in c) {
            const v = c[k];
            if (k.startsWith('__') || typeof v === 'function' || v instanceof IModelData) continue;
            object[k] = v instanceof Vec2 || v instanceof Vec3 ? v.toString() : v;
        }
        delete object.id;
        delete object.parent;
        layer.__config = makeLayerConfig(object, null);
        layer.__image = typeof layer.__config.image === 'string' ? layer.__config.image : '';
        layer.__font = typeof layer.__config.font === 'string' ? layer.__config.font : '';
        layer.__pointsize = Number(layer.__config.pointsize) || 0;
        layer.__perspective = Boolean(layer.__config.perspective);
        globalThis.__weLayerOps.push({ op: 'create', key: key, mesh: mesh, object: object });
        layer.__touchAll();
        placeLayer(layer, at);
        globalThis.__weOrderChanged = true;
        if (c.parent !== undefined) layer.setParent(c.parent);
        return layer;
    },
    destroyLayer(ref) {
        const layer = findLayer(ref);
        if (!layer) return false;
        const list = globalThis.__weLayerList;
        for (const child of list) if (child.__parent === layer) child.setParent(null);
        list.splice(list.indexOf(layer), 1);
        globalThis.__weLayers.delete(layer.__key);
        globalThis.__weLayerOps.push({ op: 'destroy', key: layer.__key });
        globalThis.__weOrderChanged = true;
        return true;
    },
    sortLayer(ref, index) {
        const layer = findLayer(ref);
        if (!layer) return false;
        placeLayer(layer, index);
        return true;
    },
};

const materialProxy = (layer, effect, pass, constants) => {
    const values = Object.create(null);
    for (const k in constants) {
        const v = constants[k];
        const parts = typeof v === 'string' ? v.trim().split(/\s+/).map(Number) : null;
        values[k] = !parts || parts.some(Number.isNaN) ? v
            : parts.length === 1 ? parts[0]
            : parts.length === 2 ? new Vec2(v)
            : new Vec3(v);
    }
    values.getAnimation = (name) => layer.getAnimation(name);
    return new Proxy(values, {
        set(target, name, value) {
            target[name] = value;
            sendMaterial(layer, effect, pass, String(name), value);
            return true;
        },
    });
};

const sendMaterial = (layer, effect, pass, name, value) => {
    let v = value;
    if (typeof v === 'boolean') v = v ? 1 : 0;
    if (typeof v === 'number') v = [v, v, v, v];
    else if (v && typeof v === 'object') v = [v.x || 0, v.y || 0, v.z || 0, v.w || 0];
    else return;
    globalThis.__weLayerOps.push({
        op: 'material',
        key: layer.__key,
        effect: effect,
        pass: pass,
        name: name,
        value: v.map((n) => Number.isFinite(n) ? n : 0),
    });
};

const makeEffect = (layer, info, index) => {
    const materials = (info.passes || []).map((c, i) => materialProxy(layer, index, i, c));
    let visible = info.visible !== false;
    return {
        name: info.name || '',
        get visible() { return visible; },
        set visible(v) {
            visible = Boolean(v);
            globalThis.__weLayerOps.push({ op: 'effect', key: layer.__key, effect: index, visible: visible });
        },
        getMaterial(i) { return materials[Number(i) || 0] || null; },
        getMaterialCount() { return materials.length; },
        setMaterialProperty(name, value) { sendMaterial(layer, index, null, String(name), value); },
        executeMaterialFunction() {},
    };
};

const videos = new Map();

const makeVideo = (index, duration) => {
    const wrap = (time) => duration > 0 ? ((time % duration) + duration) % duration : Math.max(0, time);
    const callbacks = [];
    let controlled = false;
    let playing = true;
    let rate = 1;
    let loop = true;
    let time = 0;
    let sent = null;
    const now = () => controlled ? time : wrap(globalThis.engine.runtime || 0);
    const control = () => {
        time = now();
        controlled = true;
    };
    const send = () => {
        if (index === null || !controlled || sent === time) return;
        sent = time;
        globalThis.__weLayerOps.push({ op: 'video', video: index, time: time });
    };
    const api = {
        get duration() { return duration; },
        get rate() { return rate; },
        set rate(v) {
            const next = Number(v);
            if (!Number.isFinite(next) || next === rate) return;
            control();
            rate = next;
        },
        get loop() { return loop; },
        set loop(v) {
            if (Boolean(v) === loop) return;
            control();
            loop = Boolean(v);
        },
        play() {
            if (playing) return;
            if (!loop && duration > 0 && time >= duration - 0.001) time = 0;
            playing = true;
        },
        pause() {
            control();
            playing = false;
            send();
        },
        stop() {
            control();
            playing = false;
            time = 0;
            send();
        },
        isPlaying() { return playing; },
        getCurrentTime() { return now(); },
        setCurrentTime(v) {
            control();
            time = Math.min(Math.max(0, Number(v) || 0), Math.max(0, duration - 0.001));
            send();
        },
        addEndedCallback(callback) {
            if (typeof callback === 'function') callbacks.push(callback);
        },
    };
    const step = (frametime, runtime) => {
        if (!playing || duration <= 0) return;
        const next = controlled ? time + frametime * rate : runtime;
        const ended = controlled
            ? next >= duration || next < 0
            : Math.floor(runtime / duration) > Math.floor((runtime - frametime) / duration);
        if (controlled) {
            time = loop ? wrap(next) : Math.min(Math.max(0, next), duration - 0.001);
            if (ended && !loop) playing = false;
        }
        if (ended) {
            for (const callback of callbacks.slice()) {
                try { callback(); } catch (_) {}
            }
        }
        send();
    };
    return { api, step };
};

globalThis.__weSetLayerVideo = function(key, index, duration) {
    const layer = globalThis.__weLayers.get(key);
    if (!layer) return;
    if (!videos.has(index)) videos.set(index, makeVideo(index, duration));
    layer.__video = videos.get(index);
};

const makeParticle = (layer) => {
    const send = (command) => {
        globalThis.__weLayerOps.push({ op: 'particle', key: layer.__key, command: command });
    };
    const values = Object.create(null);
    const written = new Set();
    const numbers = (value) => {
        const v = typeof value === 'object' && value ? [value.x, value.y, value.z] : [value, value, value];
        return v.map((n) => Number.isFinite(Number(n)) ? Number(n) : 0);
    };
    const instance = new Proxy(values, {
        get(target, name) {
            const value = target[name];
            return value instanceof Vec3 ? value.copy() : value;
        },
        set(target, name, value) {
            const v = numbers(value);
            target[name] = typeof value === 'object' && value ? new Vec3(v[0], v[1], v[2]) : v[0];
            written.add(name);
            send({ set: [String(name), v] });
            return true;
        },
    });
    return {
        instance,
        playing: true,
        send,
        fill(fields) {
            for (const name in fields) {
                if (written.has(name)) continue;
                const v = fields[name];
                values[name] = v.length === 3 ? new Vec3(v[0], v[1], v[2]) : v[0];
            }
        },
    };
};

globalThis.__weSetLayerParticle = function(key, fields) {
    const layer = globalThis.__weLayers.get(key);
    if (layer) layer.__particleState().fill(JSON.parse(fields));
};

globalThis.__weSetLayerPlaying = function(key, playing) {
    const layer = globalThis.__weLayers.get(key);
    if (layer) layer.__particleState().playing = playing;
};

globalThis.__weSyncLayerField = function(key, field, valueJson) {
    const layer = globalThis.__weLayers.get(key);
    if (!layer) return;
    const value = JSON.parse(valueJson);
    if (field === 'text') layer.__text = String(value == null ? '' : value);
    else if (field === 'visible') layer.__visible = Boolean(value);
    else if (field === 'alpha') layer.__alpha = Number(value) || 0;
    else if (field === 'volume') layer.__volume = Number(value) || 0;
    else if (field === 'origin' || field === 'scale' || field === 'angles' || field === 'color') {
        __weAssignVector(layer, '__' + field, value, field !== 'color');
    }
};

const layerConfigVector = (name, value) => {
    if (value instanceof Vec3 || value instanceof Vec2) return value.copy();
    if (name === 'size') return new Vec2(value);
    return new Vec3(value);
};

const makeLayerConfig = (raw, fallback) => {
    const out = {};
    const src = raw && typeof raw === 'object' ? raw : (fallback || {});
    for (const k in src) {
        const v = src[k];
        if (v === undefined || v === null || typeof v === 'function' || v instanceof IModelData) continue;
        if (k === 'origin' || k === 'scale' || k === 'angles' || k === 'color') {
            out[k] = layerConfigVector(k, v);
        } else if (k === 'size') {
            out[k] = layerConfigVector(k, v);
        } else if (v instanceof Vec2 || v instanceof Vec3) {
            out[k] = v.copy();
        } else if (v && typeof v === 'object') {
            out[k] = JSON.parse(JSON.stringify(v));
        } else {
            out[k] = v;
        }
    }
    return out;
};

const copyLayerConfig = (cfg) => {
    const out = {};
    for (const k in cfg) {
        const v = cfg[k];
        if (v instanceof Vec2 || v instanceof Vec3) out[k] = v.copy();
        else if (v && typeof v === 'object') out[k] = JSON.parse(JSON.stringify(v));
        else out[k] = v;
    }
    return out;
};

globalThis.__weRegisterLayer = function(d) {
    const existing = globalThis.__weLayers.get(d.key);
    if (existing) {
        return existing;
    }
    const key = d.key;
    globalThis.__weNextKey = Math.max(globalThis.__weNextKey, key + 1);
    const markBit = (bit) => {
        if ((layer.__dirtyMask & bit) === 0) {
            if (!layer.__dirtyListed) {
                layer.__dirtyListed = true;
                globalThis.__weDirtyLayerList.push(layer);
            }
            layer.__dirtyMask |= bit;
        }
    };
    const markDirty = (field) => markBit(__weFieldBits[field]);
    let material = null;
    const layer = {
        name: d.name,
        __key: key,
        __id: d.id === undefined || d.id === null ? null : String(d.id),
        __parent: null,
        __attachment: null,
        __bones: Array.isArray(d.bones) ? d.bones : [],
        __boneCount: 0,
        __boneParents: [],
        __boneLocals: new Float64Array(0),
        __boneWorlds: new Float64Array(0),
        __boneOrder: [],
        __boneStamps: new Uint32Array(0),
        __boneLocalStamps: new Uint32Array(0),
        __boneMaxStamps: new Uint32Array(0),
        __boneRev: 0,
        __boneUsed: false,
        __boneFlushedRev: 0,
        __boneChain: [],
        __boneWriteData: new Float64Array(0),
        __boneWriteSlots: new Int32Array(0),
        __boneWriteCount: 0,
        __boneAttachments: Array.isArray(d.attachments) ? d.attachments.map((a) => ({
            name: String(a.name === undefined || a.name === null ? '' : a.name),
            bone: a.bone | 0,
            local: Array.isArray(a.local) && a.local.length === 16 ? a.local.slice() : __weIdentity4(),
        })) : [],
        __isCamera: Boolean(d.camera),
        __bounds: d.bounds || null,
        __clickable: d.clickable !== false,
        __dirtyMask: 0,
        __dirtyListed: false,
        __worldCache: null,
        __worldCacheRev: -1,
        __worldCacheBoneRev: -1,
        __boneDepRev: -1,
        __boneDep: false,
        __touchFrame() { markBit(256); },
        __touchAll() { for (const f in layerDefaults) markDirty(f); },
        __origin: new Vec3(d.origin[0], d.origin[1], d.origin[2]),
        __scale: new Vec3(d.scale[0], d.scale[1], d.scale[2]),
        __angles: new Vec3(d.angles[0], d.angles[1], d.angles[2]),
        __alpha: d.alpha,
        __visible: d.visible,
        __color: new Vec3(d.color[0], d.color[1], d.color[2]),
        __text: d.text,
        __volume: d.volume === undefined ? 1.0 : (Number(d.volume) || 0),
        __texFrame: null,
        __texFrameCount: 1,
        __texDuration: 1.0,
        __texPlaying: true,
        __texControlled: false,
        __texElapsed: 0.0,
        __video: null,
        get origin() { return this.__origin.copy(); },
        set origin(v) { __weAssignVector(this, '__origin', v, true); markBit(1); },
        get scale() { return this.__scale.copy(); },
        set scale(v) { __weAssignVector(this, '__scale', v, true); markBit(2); },
        get angles() { return this.__angles.copy(); },
        set angles(v) { __weAssignVector(this, '__angles', v, true); markBit(4); },
        get alpha() { return this.__alpha; },
        set alpha(v) { this.__alpha = Number(v) || 0; markBit(8); },
        get visible() { return this.__visible; },
        set visible(v) { this.__visible = Boolean(v); markBit(16); },
        get color() { return this.__color.copy(); },
        set color(v) { __weAssignVector(this, '__color', v, false); markBit(32); },
        get text() { return this.__text; },
        set text(v) { this.__text = String(v == null ? '' : v); markBit(64); },
        get volume() { return this.__volume; },
        set volume(v) { this.__volume = Number(v) || 0; markBit(128); },
        __particle: null,
        __particleState() {
            if (!this.__particle) this.__particle = makeParticle(this);
            return this.__particle;
        },
        __control(command, playing) {
            this.__particleState().send(command);
            this.__particle.playing = playing;
        },
        get instance() { return this.__particleState().instance; },
        play() {
            if (this.__particle) this.__control('play', true);
            else globalThis.__weSoundTriggers.push(this.name);
        },
        stop() { if (this.__particle) this.__control('stop', false); },
        pause() { if (this.__particle) this.__control('pause', false); },
        isPlaying() { return this.__particle ? this.__particle.playing : false; },
        emitParticles(count) {
            const amount = count === undefined ? 1 : Math.trunc(Number(count) || 0);
            this.__control({ emit: amount }, true);
        },
        getMaterial() {
            if (!material) material = materialProxy(layer, null, null, d.material || {});
            return material;
        },
        getEffect(ref) {
            if (typeof ref === 'number') return layer.__effects[ref] || null;
            const text = String(ref);
            return layer.__effects.find((e) => e.name === text) || layer.__effects[Number(text)] || null;
        },
        getEffectCount() { return layer.__effects.length; },
        __animations: new Map(),
        getAnimation(animName) {
            const name = String(animName == null ? '' : animName);
            const key = 'a:' + name;
            if (layer.__animations.has(key)) return layer.__animations.get(key);
            let playing = true;
            const anim = {
                name,
                rate: 1.0,
                blend: 1.0,
                play() { playing = true; },
                pause() { playing = false; },
                stop() { playing = false; },
                isPlaying() { return playing; },
                getFrame() { return 0; },
                setFrame() {},
            };
            layer.__animations.set(key, anim);
            return anim;
        },
        getAnimationLayer(nameOrIdx) {
            const name = String(nameOrIdx == null ? '' : nameOrIdx);
            const key = 'l:' + name;
            if (layer.__animations.has(key)) return layer.__animations.get(key);
            let playing = true;
            const animLayer = {
                name,
                getAnimation: (animName) => {
                    const subName = String(animName == null ? '' : animName);
                    const subKey = 'a:' + subName;
                    if (!layer.__animations.has(subKey)) {
                        let subPlaying = true;
                        layer.__animations.set(subKey, {
                            name: subName,
                            rate: 1.0,
                            blend: 1.0,
                            play() { subPlaying = true; },
                            pause() { subPlaying = false; },
                            stop() { subPlaying = false; },
                            isPlaying() { return subPlaying; },
                            getFrame() { return 0; },
                            setFrame() {},
                        });
                    }
                    return layer.__animations.get(subKey);
                },
                isPlaying() { return playing; },
                play() { playing = true; },
                pause() { playing = false; },
                stop() { playing = false; },
                getFrame() { return 0; },
                setFrame() {},
                getBlend() { return 1.0; },
                setBlend() {},
                setVisible() {},
            };
            layer.__animations.set(key, animLayer);
            return animLayer;
        },
        getAnimationLayerCount() { return 0; },
        getBoneCount() { __weMarkBoneUsed(layer); return layer.__boneCount; },
        getBoneIndex(name) {
            __weMarkBoneUsed(layer);
            if (typeof name !== 'string' || name === '') return -1;
            for (let i = 0; i < layer.__bones.length; i++) {
                if (layer.__bones[i].name === name) return i;
            }
            return -1;
        },
        getBoneParentIndex(ref) {
            const index = __weBoneIndexOf(layer, ref);
            if (index < 0) return -1;
            const parent = layer.__boneParents[index];
            return parent >= 0 && parent < layer.__boneCount ? parent : -1;
        },
        getBoneTransform(ref) {
            const index = __weBoneIndexOf(layer, ref);
            if (index < 0) return null;
            __weEnsureBoneWorld(layer, index);
            const out = new Mat4();
            __weMatMulFlat(out.m, 0, worldMatrix(layer), 0, layer.__boneWorlds, index * 16);
            return out;
        },
        setBoneTransform(ref, matrix) {
            const index = __weBoneIndexOf(layer, ref);
            if (index < 0) return;
            const parts = __weMatrixParts(matrix);
            if (!parts || !parts.every(Number.isFinite)) return;
            const inverse = __weInvertFinite(worldMatrix(layer));
            if (!inverse) return;
            const model = matMul(inverse, parts);
            if (!__weMatFinite(model)) return;
            __weRecordBoneWrite(layer, index, false, model);
        },
        getLocalBoneTransform(ref) {
            const index = __weBoneIndexOf(layer, ref);
            if (index < 0) return null;
            return new Mat4(__weMatFromFlat(layer.__boneLocals, index * 16));
        },
        setLocalBoneTransform(ref, matrix) {
            const index = __weBoneIndexOf(layer, ref);
            if (index < 0) return;
            const parts = __weMatrixParts(matrix);
            if (!parts || !parts.every(Number.isFinite)) return;
            __weRecordBoneWrite(layer, index, true, parts);
        },
        getLocalBoneOrigin(ref) {
            const index = __weBoneIndexOf(layer, ref);
            if (index < 0) return null;
            const m = layer.__boneLocals;
            const base = index * 16;
            return new Vec3(m[base + 12], m[base + 13], m[base + 14]);
        },
        setLocalBoneOrigin(ref, v) {
            const index = __weBoneIndexOf(layer, ref);
            if (index < 0) return;
            const a = __weFiniteVector(v);
            if (a === null) return;
            const m = layer.__boneLocals;
            const base = index * 16;
            m[base + 12] = a[0];
            m[base + 13] = a[1];
            m[base + 14] = a[2];
            __weMarkBoneLocal(layer, index);
            __weStoreBoneWrite(layer, index, true, m, base);
        },
        getLocalBoneAngles(ref) {
            const index = __weBoneIndexOf(layer, ref);
            if (index < 0) return null;
            const m = layer.__boneLocals;
            const b = index * 16;
            const z = Math.atan2(m[b + 1], m[b]);
            const y = Math.atan2(-m[b + 2], Math.sqrt(m[b + 6] * m[b + 6] + m[b + 10] * m[b + 10]));
            const s = Math.sin(z), c = Math.cos(z);
            const x = Math.atan2(s * m[b + 8] - c * m[b + 9], c * m[b + 5] - s * m[b + 4]);
            return new Vec3(x, y, z);
        },
        setLocalBoneAngles(ref, v) {
            const index = __weBoneIndexOf(layer, ref);
            if (index < 0) return;
            const a = __weFiniteVector(v);
            if (a === null) return;
            const m = layer.__boneLocals;
            const b = index * 16;
            const cx = Math.cos(a[0]), sx = Math.sin(a[0]);
            const cy = Math.cos(a[1]), sy = Math.sin(a[1]);
            const cz = Math.cos(a[2]), sz = Math.sin(a[2]);
            m[b] = cy * cz; m[b + 1] = cy * sz; m[b + 2] = -sy; m[b + 3] = 0;
            m[b + 4] = sy * cz * sx - cx * sz; m[b + 5] = sy * sz * sx + cx * cz; m[b + 6] = sx * cy; m[b + 7] = 0;
            m[b + 8] = cx * cz * sy + sx * sz; m[b + 9] = cx * sz * sy - sx * cz; m[b + 10] = cx * cy; m[b + 11] = 0;
            __weMarkBoneLocal(layer, index);
            __weStoreBoneWrite(layer, index, true, m, b);
        },
        applyBonePhysicsImpulse(bone, linear, angular) {},
        resetBonePhysicsSimulation(bone) {},
        getBlendShapeIndex(name) {
            if (typeof name !== 'string') return -1;
            return -1;
        },
        getBlendShapeWeight(shape) { return 0; },
        setBlendShapeWeight(shape, weight) {
            const w = __weFiniteNumber(weight);
            if (w === undefined) return;
        },
        getParticle(pName) {
            return {
                name: String(pName == null ? '' : pName),
                start() {},
                stop() {},
                pause() {},
                isPlaying() { return true; },
                getControlPoint() { return { offset: new Vec3(0, 0, 0) }; },
            };
        },
        getVideoTexture() {
            if (!layer.__video) layer.__video = makeVideo(null, 0);
            return layer.__video.api;
        },
        getParent() { return layer.__parent; },
        getChildren() { return globalThis.__weLayerList.filter((l) => l.__parent === layer); },
        setParent(ref, attachment, adjustTransforms) {
            let parent = null;
            if (typeof ref === 'number') {
                if (Number.isInteger(ref) && ref >= 0 && ref < globalThis.__weLayerList.length) {
                    parent = globalThis.__weLayerList[ref] || null;
                }
            } else if (ref !== undefined && ref !== null) {
                parent = findLayer(ref);
            }
            const adjust = (typeof attachment === 'boolean' && attachment) ||
                           (typeof adjustTransforms === 'boolean' && adjustTransforms);
            let anchor = -1;
            if (parent) {
                if (typeof attachment === 'string') {
                    for (let i = 0; i < parent.__boneAttachments.length; i++) {
                        if (parent.__boneAttachments[i].name === attachment) {
                            anchor = i;
                            break;
                        }
                    }
                } else if (typeof attachment === 'number' && Number.isInteger(attachment)) {
                    anchor = attachment;
                }
                if (anchor < 0 || anchor >= parent.__boneAttachments.length) anchor = -1;
            }
            const oldParent = layer.__parent;
            const oldAttachment = layer.__attachment;
            if (parent === layer) {
                layer.__parent = null;
                layer.__attachment = null;
                __weTransformRev++;
                globalThis.__weLayerOps.push({
                    op: 'parent',
                    key: key,
                    parent: null,
                    attachment: null,
                });
                throw new Error('Invalid parent configuration.');
            }
            if (parent) {
                for (let p = parent; p; p = p.__parent) {
                    if (p === layer) throw new Error('Invalid parent configuration.');
                }
            }
            const attachmentName = parent && anchor >= 0 ? parent.__boneAttachments[anchor].name : null;
            if (layer.__parent === parent && layer.__attachment === attachmentName) {
                return;
            }
            if (adjust) {
                if (parent && attachmentName !== null) {
                    layer.__parent = parent;
                    layer.__attachment = attachmentName;
                    __weTransformRev++;
                    layer.origin = new Vec3(0, 0, 0);
                    layer.angles = new Vec3(0, 0, 0);
                    globalThis.__weLayerOps.push({
                        op: 'parent',
                        key: key,
                        parent: parent.__key,
                        attachment: attachmentName,
                    });
                    return;
                }
                if (!__weKeepWorldUnderParent(layer, parent, oldParent, oldAttachment)) {
                    throw new Error('Invalid parent configuration.');
                }
                layer.__parent = parent;
                layer.__attachment = null;
                __weTransformRev++;
                globalThis.__weLayerOps.push({
                    op: 'parent',
                    key: key,
                    parent: parent ? parent.__key : null,
                    attachment: null,
                });
                return;
            }
            layer.__parent = parent;
            layer.__attachment = attachmentName;
            __weTransformRev++;
            globalThis.__weLayerOps.push({
                op: 'parent',
                key: key,
                parent: parent ? parent.__key : null,
                attachment: attachmentName,
            });
        },
        removeFromParent() { layer.setParent(null); },
        getAttachmentIndex(name) {
            const text = String(name);
            for (let i = 0; i < layer.__boneAttachments.length; i++) {
                if (layer.__boneAttachments[i].name === text) return i;
            }
            return -1;
        },
        getAttachmentMatrix(ref) { return __weLayerAttachmentMatrix(layer, ref); },
        getAttachmentOrigin(ref) { return __weLayerAttachmentMatrix(layer, ref).translation(); },
        getAttachmentAngles(ref) { return __weLayerAttachmentMatrix(layer, ref).extractEuler(); },
        transformAttachmentToTexture(target, attachment) {
            return __weTransformAttachmentToTexture(layer, target, attachment);
        },
        getTransformMatrix() { return new Mat4(worldMatrix(layer)); },
        rotateObjectSpace(v) {
            const a = __weVec3Parts(v);
            const current = Mat4.fromEuler(layer.__angles.x, layer.__angles.y, layer.__angles.z);
            const increment = Mat4.fromEuler(a[0] * __weRad, a[1] * __weRad, a[2] * __weRad);
            const next = new Mat4(__weMatMul(current.m, increment.m, 4));
            layer.angles = next.extractEuler();
        },
        lookAt(target, up) { __weTurnLayerToward(layer, target, up, false, false, 360); },
        lookAtYaw(target, up) { __weTurnLayerToward(layer, target, up, true, false, 360); },
        lookAtSmooth(target, turnSpeed, up) {
            let speed = 360;
            let upVector = up;
            if (turnSpeed instanceof Vec3 || (turnSpeed !== null && typeof turnSpeed === 'object')) {
                upVector = turnSpeed;
            } else if (typeof turnSpeed === 'number' && Number.isFinite(turnSpeed)) {
                speed = turnSpeed;
            }
            __weTurnLayerToward(layer, target, upVector, false, true, speed);
        },
        lookAtYawSmooth(target, turnSpeed, up) {
            let speed = 360;
            let upVector = up;
            if (turnSpeed instanceof Vec3 || (turnSpeed !== null && typeof turnSpeed === 'object')) {
                upVector = turnSpeed;
            } else if (typeof turnSpeed === 'number' && Number.isFinite(turnSpeed)) {
                speed = turnSpeed;
            }
            __weTurnLayerToward(layer, target, upVector, true, true, speed);
        },
        size: d.size ? new Vec2(d.size[0], d.size[1]) : new Vec2(100, 100),
        parallaxDepth: new Vec2(0, 0),
        solid: d.solid === true,
        get image() { return this.__image; },
        get font() { return this.__font; },
        get pointsize() { return this.__pointsize; },
        get perspective() { return this.__perspective; },
        id: d.id === undefined || d.id === null ? 0 : d.id,
        getTextureAnimation() {
            const self = this;
            return {
                setFrame(idx) {
                    const raw = Math.max(0, Math.floor(Number(idx) || 0));
                    const fc = self.__texFrameCount | 0;
                    const n = fc > 1 ? Math.min(fc - 1, raw) : raw;
                    self.__texControlled = true;
                    if (self.__texDuration > 0 && fc > 1) {
                        self.__texElapsed = (n / fc) * self.__texDuration;
                    }
                    if (self.__texFrame !== n) {
                        self.__texFrame = n;
                        markDirty('texFrame');
                    }
                },
                getFrame() {
                    if (self.__texFrame != null) return self.__texFrame;
                    const fc = Math.max(1, self.__texFrameCount | 0);
                    const dur = self.__texDuration > 0 ? self.__texDuration : 1.0;
                    const phase = ((self.__texElapsed % dur) + dur) % dur;
                    return Math.min(fc - 1, Math.floor((phase / dur) * fc));
                },
                play() {
                    self.__texControlled = true;
                    self.__texPlaying = true;
                    if (self.__texFrame == null) {
                        self.__texFrame = 0;
                    }
                    markDirty('texFrame');
                },
                pause() {
                    self.__texControlled = true;
                    self.__texPlaying = false;
                    if (self.__texFrame == null) {
                        self.__texFrame = this.getFrame();
                    }
                    markDirty('texFrame');
                },
                stop() {
                    self.__texControlled = true;
                    self.__texPlaying = false;
                    self.__texElapsed = 0.0;
                    if (self.__texFrame !== 0) {
                        self.__texFrame = 0;
                    }
                    markDirty('texFrame');
                },
                isPlaying() { return !!self.__texPlaying; },
                get frameCount() { return Math.max(1, self.__texFrameCount | 0); },
                get duration() { return self.__texDuration > 0 ? self.__texDuration : 1.0; },
            };
        },
        getLayer(n) { return globalThis.__weScene.getLayer(n); },
    };
    __weInitBones(layer, Math.max(Number(d.boneCount) || 0, layer.__bones.length));
    const rawConfig = d.config && typeof d.config === 'object' ? d.config : null;
    const fallbackConfig = {
        name: d.name,
        origin: d.origin,
        scale: d.scale,
        angles: d.angles,
        alpha: d.alpha,
        visible: d.visible,
        color: d.color,
    };
    if (d.text) fallbackConfig.text = d.text;
    if (d.size) fallbackConfig.size = d.size;
    layer.__config = makeLayerConfig(rawConfig, fallbackConfig);
    const config = rawConfig || {};
    layer.__image = typeof config.image === 'string' ? config.image : '';
    layer.__font = typeof config.font === 'string' ? config.font : '';
    layer.__pointsize = Number(config.pointsize) || 0;
    layer.__perspective = Boolean(config.perspective);
    layer.__effects = (d.effects || []).map((e, i) => makeEffect(layer, e, i));
    globalThis.__weLayers.set(key, layer);
    globalThis.__weLayerList.push(layer);
    return layer;
};

globalThis.__weLinkParents = function(pairs) {
    for (const [key, parent, attachment] of pairs) {
        const layer = globalThis.__weLayers.get(key);
        if (!layer) continue;
        layer.__parent = globalThis.__weLayers.get(parent) || null;
        layer.__attachment = attachment === undefined || attachment === null ? null : String(attachment);
        __weTransformRev++;
    }
};

globalThis.__weSyncLayerBones = function(data) {
    for (const layer of globalThis.__weLayerList) if (layer.__boneCount > 0) __weResetBoneState(layer);
    let pos = 0;
    while (pos < data.length) {
        const layer = globalThis.__weLayers.get(data[pos]);
        const boneCount = data[pos + 1];
        const size = boneCount * 16;
        pos += 2;
        if (layer) {
            if (layer.__boneCount !== boneCount) __weAllocBones(layer, boneCount);
            layer.__boneLocals.set(data.subarray(pos, pos + size));
            layer.__boneWorlds.set(data.subarray(pos + size, pos + size * 2));
        }
        pos += size * 2;
    }
    __weBoneWorldEpoch++;
};

globalThis.__weTakeBoneUsers = function() {
    if (globalThis.__weBoneUsedList.length === 0) return null;
    const keys = Float64Array.from(globalThis.__weBoneUsedList, (layer) => layer.__key);
    globalThis.__weBoneUsedList.length = 0;
    return keys;
};

const __weScratch = (size) => {
    if (__weScratchBuffer.length < size) __weScratchBuffer = new Float64Array(size * 2);
    return __weScratchBuffer;
};
let __weScratchBuffer = new Float64Array(1024);

globalThis.__weTakeBoneOverrides = function() {
    const written = globalThis.__weLayerList.filter((layer) => layer.__boneWriteCount > 0);
    if (written.length === 0) return null;
    const out = __weScratch(written.reduce((total, layer) => total + 2 + layer.__boneWriteCount * 18, 0));
    let pos = 0;
    for (const layer of written) {
        const size = layer.__boneWriteCount * 18;
        out[pos] = layer.__key;
        out[pos + 1] = layer.__boneWriteCount;
        out.set(layer.__boneWriteData.subarray(0, size), pos + 2);
        pos += 2 + size;
        layer.__boneWriteCount = 0;
        layer.__boneWriteSlots.fill(-1);
    }
    return out.subarray(0, pos);
};

globalThis.__weSetLayerTexAnim = function(key, frameCount, duration) {
    const l = globalThis.__weLayers.get(key);
    if (!l) return;
    l.__texFrameCount = Math.max(1, Math.floor(Number(frameCount) || 1));
    l.__texDuration = Math.max(1.0 / 120.0, Number(duration) || 1.0);
};

globalThis.__weTakeLayerMutations = function() {
    const dirty = globalThis.__weDirtyLayerList;
    if (dirty.length === 0) return null;
    globalThis.__weDirtyLayerList = [];
    const out = __weScratch(dirty.reduce((total, layer) => total + 20 + ((layer.__dirtyMask & 64) !== 0 ? layer.__text.length : 0), 0));
    const num = (v) => Number.isFinite(v) ? v : 0;
    let pos = 0;
    for (const layer of dirty) {
        let mask = layer.__dirtyMask;
        layer.__dirtyMask = 0;
        layer.__dirtyListed = false;
        if (layer.__texFrame === null || layer.__texFrame === undefined) mask &= ~256;
        if (mask === 0 || globalThis.__weLayers.get(layer.__key) !== layer) continue;
        out[pos++] = layer.__key;
        out[pos++] = mask;
        const vector = (v) => { out[pos++] = num(v.x); out[pos++] = num(v.y); out[pos++] = num(v.z); };
        if ((mask & 1) !== 0) vector(layer.__origin);
        if ((mask & 2) !== 0) vector(layer.__scale);
        if ((mask & 4) !== 0) vector(layer.__angles);
        if ((mask & 8) !== 0) out[pos++] = num(layer.__alpha);
        if ((mask & 16) !== 0) out[pos++] = layer.__visible ? 1 : 0;
        if ((mask & 32) !== 0) vector(layer.__color);
        if ((mask & 64) !== 0) {
            const text = layer.__text;
            out[pos++] = text.length;
            for (let i = 0; i < text.length; i++) out[pos++] = text.charCodeAt(i);
        }
        if ((mask & 128) !== 0) out[pos++] = num(layer.__volume);
        if ((mask & 256) !== 0) out[pos++] = num(Number(layer.__texFrame));
    }
    return pos === 0 ? null : out.subarray(0, pos);
};

globalThis.__weTakeSceneOps = function() {
    if (
        globalThis.__weLayerOps.length === 0 &&
        globalThis.__weSoundTriggers.length === 0 &&
        !globalThis.__weOrderChanged
    ) {
        return null;
    }
    const payload = {
        layerOps: globalThis.__weLayerOps,
        soundTriggers: globalThis.__weSoundTriggers,
        order: globalThis.__weOrderChanged ? globalThis.__weLayerList.map((l) => l.__key) : null,
    };
    globalThis.__weOrderChanged = false;
    globalThis.__weLayerOps = [];
    globalThis.__weSoundTriggers = [];
    return JSON.stringify(payload);
};

globalThis.engine = {
    frametime: 1.0 / 60.0,
    runtime: 0.0,
    canvasSize: new Vec2(1920, 1080),
    screenResolution: new Vec2(1920, 1080),
    userProperties: {},
    AUDIO_RESOLUTION_16: 16,
    AUDIO_RESOLUTION_32: 32,
    AUDIO_RESOLUTION_64: 64,
    isDesktop() { return true; },
    isDesktopDevice() { return true; },
    isMobileDevice() { return false; },
    isWallpaper() { return true; },
    isScreensaver() { return false; },
    isRunningInEditor() { return false; },
    isLandscape() { return this.canvasSize.x >= this.canvasSize.y; },
    isPortrait() { return this.canvasSize.y > this.canvasSize.x; },
    openUserShortcut() {},
    vram: 4096,
    get timeOfDay() {
        const d = new Date();
        return (d.getHours() * 3600 + d.getMinutes() * 60 + d.getSeconds() + d.getMilliseconds() * 0.001) / 86400.0;
    },
    registerAsset(path) { return String(path || ''); },
    registerAudioBuffers(resolution) {
        const n = resolution === 64 ? 64 : (resolution === 32 ? 32 : 16);
        const buf = {
            resolution: n,
            left: new Array(n).fill(0),
            right: new Array(n).fill(0),
            average: new Array(n).fill(0),
        };
        globalThis.__weAudioBuffers.push(buf);
        return buf;
    },
    setTimeout(cb, delayMs) {
        if (typeof cb !== 'function') return function() {};
        const id = globalThis.__weNextTimerId++;
        const triggerAt = globalThis.engine.runtime + Math.max(0, Number(delayMs) || 0) * 0.001;
        const entry = { id, cb, triggerAt, intervalSec: 0, cancelled: false };
        globalThis.__weTimers.push(entry);
        return function() { entry.cancelled = true; };
    },
    setInterval(cb, intervalMs) {
        if (typeof cb !== 'function') return function() {};
        const id = globalThis.__weNextTimerId++;
        const intervalSec = Math.max(0.001, (Number(intervalMs) || 1) * 0.001);
        const entry = {
            id,
            cb,
            triggerAt: globalThis.engine.runtime + intervalSec,
            intervalSec,
            cancelled: false,
        };
        globalThis.__weTimers.push(entry);
        return function() { entry.cancelled = true; };
    },
};

globalThis.input = {
    cursorWorldPosition: new Vec3(0, 0, 0),
    cursorScreenPosition: new Vec2(0, 0),
    cursorLeftDown: false,
};

if (typeof globalThis.console === 'undefined') {
    globalThis.console = {
        log() {},
        warn() {},
        error() {},
        info() {},
        debug() {},
    };
}

globalThis.__weTickFrame = function(frametime, runtime, cx, cy, cz) {
    globalThis.engine.frametime = frametime;
    globalThis.engine.runtime = runtime;
    globalThis.input.cursorWorldPosition.x = cx;
    globalThis.input.cursorWorldPosition.y = cy;
    globalThis.input.cursorWorldPosition.z = cz;
    const cw = Math.max(globalThis.engine.canvasSize.x || 1, 1);
    const ch = Math.max(globalThis.engine.canvasSize.y || 1, 1);
    const screen = globalThis.engine.screenResolution;
    globalThis.input.cursorScreenPosition.x = cx / cw * screen.x;
    globalThis.input.cursorScreenPosition.y = (1 - cy / ch) * screen.y;

    const layers = globalThis.__weLayerList;
    for (let i = 0; i < layers.length; i++) {
        const l = layers[i];
        if (l.__texFrameCount > 1 && l.__texPlaying) {
            const dur = l.__texDuration > 0 ? l.__texDuration : 1.0;
            l.__texElapsed = (l.__texElapsed + Math.max(0, frametime)) % dur;
            if (l.__texControlled) {
                const fc = l.__texFrameCount | 0;
                const f = Math.min(fc - 1, Math.floor((l.__texElapsed / dur) * fc));
                if (l.__texFrame !== f) {
                    l.__texFrame = f;
                    l.__touchFrame();
                }
            }
        }
    }

    for (const video of videos.values()) video.step(Math.max(0, frametime), runtime);

    const timers = globalThis.__weTimers;
    if (timers.length > 0) {
        const remaining = [];
        for (let i = 0; i < timers.length; i++) {
            const t = timers[i];
            if (t.cancelled) continue;
            if (runtime >= t.triggerAt) {
                try { t.cb(); } catch (_) {}
                if (!t.cancelled && t.intervalSec > 0) {
                    t.triggerAt = runtime + t.intervalSec;
                    remaining.push(t);
                }
            } else {
                remaining.push(t);
            }
        }
        globalThis.__weTimers = remaining;
    }
};

globalThis.__weUpdateAudioBuffers = function(left64, right64) {
    const bufs = globalThis.__weAudioBuffers;
    for (let b = 0; b < bufs.length; b++) {
        const buf = bufs[b];
        const n = buf.resolution;
        const step = 64 / n;
        for (let i = 0; i < n; i++) {
            let l = 0, r = 0;
            for (let k = 0; k < step; k++) {
                const idx = i * step + k;
                l += left64[idx] || 0;
                r += right64[idx] || 0;
            }
            l /= step;
            r /= step;
            buf.left[i] = l;
            buf.right[i] = r;
            buf.average[i] = 0.5 * (l + r);
        }
    }
};

globalThis.__weHasAudioBuffers = function() {
    return globalThis.__weAudioBuffers.length > 0;
};

globalThis.__weHasMediaListeners = function() {
    for (let i = 0; i < globalThis.__weScripts.length; i++) {
        const rec = globalThis.__weScripts[i];
        if (rec && !rec._destroyed && (rec.mediaPropertiesChanged || rec.mediaThumbnailChanged || rec.mediaPlaybackChanged || rec.mediaTimelineChanged || rec.mediaStatusChanged)) {
            return true;
        }
    }
    return false;
};

globalThis.__weDispatchMedia = function(events) {
    const statusEvent = events.status || null;
    const propsEvent = events.properties || null;
    const thumbWire = events.thumbnail || null;
    const thumbEvent = thumbWire ? {
        type: 'mediaThumbnailChanged',
        hasThumbnail: !!thumbWire.hasThumbnail,
        primaryColor: new Vec3(thumbWire.primaryColor[0], thumbWire.primaryColor[1], thumbWire.primaryColor[2]),
        secondaryColor: new Vec3(thumbWire.secondaryColor[0], thumbWire.secondaryColor[1], thumbWire.secondaryColor[2]),
        tertiaryColor: new Vec3(thumbWire.tertiaryColor[0], thumbWire.tertiaryColor[1], thumbWire.tertiaryColor[2]),
        textColor: new Vec3(thumbWire.textColor[0], thumbWire.textColor[1], thumbWire.textColor[2]),
        highContrastColor: new Vec3(thumbWire.highContrastColor[0], thumbWire.highContrastColor[1], thumbWire.highContrastColor[2]),
    } : null;
    const playbackState = events.playback;
    const playbackEvent = playbackState === null || playbackState === undefined ? null : {
        type: 'mediaPlaybackChanged',
        state: playbackState,
        isPlaying() { return playbackState === 1; },
        isPaused() { return playbackState === 2; },
        isStopped() { return playbackState === 0; },
    };
    const timelineWire = events.timeline || null;
    const timelineEvent = timelineWire ? {
        type: 'mediaTimelineChanged',
        position: Number(timelineWire.position) || 0,
        duration: Number(timelineWire.duration) || 0,
    } : null;
    for (let i = 0; i < globalThis.__weScripts.length; i++) {
        const rec = globalThis.__weScripts[i];
        if (!rec || rec._destroyed) continue;
        if (statusEvent && rec.mediaStatusChanged) {
            try { rec.mediaStatusChanged(statusEvent); } catch (_) {}
        }
        if (propsEvent && rec.mediaPropertiesChanged) {
            try { rec.mediaPropertiesChanged(propsEvent); } catch (_) {}
        }
        if (thumbEvent && rec.mediaThumbnailChanged) {
            try { rec.mediaThumbnailChanged(thumbEvent); } catch (_) {}
        }
        if (playbackEvent && rec.mediaPlaybackChanged) {
            try { rec.mediaPlaybackChanged(playbackEvent); } catch (_) {}
        }
        if (timelineEvent && rec.mediaTimelineChanged) {
            try { rec.mediaTimelineChanged(timelineEvent); } catch (_) {}
        }
    }
};

const cursorHit = (layer, wx, wy) => {
    if (!layer) return true;
    if (!layer.__clickable) return false;
    const seen = [];
    for (let l = layer; l && !seen.includes(l); l = l.__parent) {
        if (!l.__visible) return false;
        seen.push(l);
    }
    if (!layer.__bounds) return true;
    const inverse = matInverse(worldMatrix(layer));
    if (!inverse) return false;
    const z = worldMatrix(layer)[14];
    const x = inverse[0] * wx + inverse[4] * wy + inverse[8] * z + inverse[12];
    const y = inverse[1] * wx + inverse[5] * wy + inverse[9] * z + inverse[13];
    const [x0, x1, y0, y1] = layer.__bounds;
    return x >= x0 && x <= x1 && y >= y0 && y <= y1;
};

const cursorEvent = (wx, wy, wz) => ({
    worldPosition: new Vec3(wx, wy, wz),
    rawPosition: new Vec2(wx, wy),
});

const cursorScripts = () => globalThis.__weScripts.filter((rec) => rec && !rec._destroyed
    && (rec.cursorDown || rec.cursorUp || rec.cursorClick || rec.cursorMove || rec.cursorEnter || rec.cursorLeave));

const callCursor = (rec, name, ev) => {
    if (rec._destroyed || !rec[name]) return;
    try { rec[name](ev); } catch (_) {}
};

let cursorCaptured = null;

globalThis.__weDispatchCursorDown = function(wx, wy, wz) {
    globalThis.input.cursorLeftDown = true;
    const ev = cursorEvent(wx, wy, wz);
    cursorCaptured = cursorScripts().filter((rec) => cursorHit(rec.layer, wx, wy));
    for (const rec of cursorCaptured) callCursor(rec, 'cursorDown', ev);
};

globalThis.__weDispatchCursorUp = function(wx, wy, wz) {
    globalThis.input.cursorLeftDown = false;
    const ev = cursorEvent(wx, wy, wz);
    const captured = cursorCaptured || [];
    cursorCaptured = null;
    const hit = cursorScripts().filter((rec) => cursorHit(rec.layer, wx, wy));
    for (const rec of new Set([...captured, ...hit])) callCursor(rec, 'cursorUp', ev);
    for (const rec of captured) {
        if (hit.includes(rec)) callCursor(rec, 'cursorClick', ev);
    }
};

globalThis.__weDispatchCursorMove = function(wx, wy, wz) {
    const ev = cursorEvent(wx, wy, wz);
    if (cursorCaptured) {
        for (const rec of cursorCaptured) callCursor(rec, 'cursorMove', ev);
        return;
    }
    for (const rec of cursorScripts()) {
        const inside = cursorHit(rec.layer, wx, wy);
        if (inside !== Boolean(rec._hovered)) {
            rec._hovered = inside;
            callCursor(rec, inside ? 'cursorEnter' : 'cursorLeave', ev);
        }
        if (inside) callCursor(rec, 'cursorMove', ev);
    }
};

globalThis.__weHasCursorHandlers = function() {
    for (let i = 0; i < globalThis.__weScripts.length; i++) {
        const rec = globalThis.__weScripts[i];
        if (rec && (rec.cursorDown || rec.cursorUp || rec.cursorClick || rec.cursorMove || rec.cursorEnter || rec.cursorLeave)) {
            return true;
        }
    }
    return false;
};

const layerProps = { origin: Vec3, scale: Vec3, angles: Vec3, color: Vec3, alpha: Number, visible: Boolean, text: String };

const storeResult = (rec, value) => {
    const type = layerProps[rec.prop];
    if (!type || value === undefined || value === null) return;
    if ((rec.layer.__dirtyMask & __weFieldBits[rec.prop]) !== 0) return;
    if (type === Vec3) __weAssignVector(rec.layer, '__' + rec.prop, value, rec.prop !== 'color');
    else rec.layer['__' + rec.prop] = type(value);
};

globalThis.__weSetScreenSize = function(cw, ch, sw, sh) {
    globalThis.engine.canvasSize = new Vec2(cw, ch);
    globalThis.engine.screenResolution = new Vec2(sw, sh);
};

globalThis.__weDispatchResizeScreen = function(w, h) {
    const size = new Vec2(w, h);
    for (let i = 0; i < globalThis.__weScripts.length; i++) {
        const rec = globalThis.__weScripts[i];
        if (!rec || rec._destroyed || !rec.resizeScreen) continue;
        try { rec.resizeScreen(size); } catch (_) {}
    }
};

globalThis.__weDispatchGeneralSettings = function(settings) {
    for (let i = 0; i < globalThis.__weScripts.length; i++) {
        const rec = globalThis.__weScripts[i];
        if (!rec || rec._destroyed || !rec.applyGeneralSettings) continue;
        try { rec.applyGeneralSettings(settings); } catch (_) {}
    }
};

globalThis.__weDispatchDestroy = function() {
    const scripts = globalThis.__weScripts;
    for (let i = 0; i < scripts.length; i++) {
        const rec = scripts[i];
        if (!rec || rec._destroyed) continue;
        rec._destroyed = true;
        if (rec.destroy) {
            try { rec.destroy(); } catch (_) {}
        }
    }
    globalThis.__weTimers = [];
};

globalThis.__weEvalInit = function(id, initialVal, prop) {
    const rec = globalThis.__weScripts[id];
    if (!rec) return initialVal;
    rec.prop = prop;
    globalThis.__weCurrentLayer = rec.layer;
    let res = initialVal;
    if (rec.init) {
        const out = rec.init(initialVal);
        if (out !== undefined) res = out;
    }
    storeResult(rec, res);
    return res;
};

const __weConvertUserProperties = function(raw, kinds) {
    const out = {};
    if (!raw || typeof raw !== 'object') return out;
    for (const k in raw) {
        let v = raw[k];
        const kind = kinds && kinds[k];
        if (kind === 'color' && !(v instanceof Vec3)) v = new Vec3(v);
        else if ((kind === 'combo-int' || kind === 'combo-any') && typeof v === 'string' && /^-?\d+$/.test(v.trim())) v = Number(v);
        out[k] = v;
    }
    return out;
};

globalThis.__weSetUserProperties = function(propsJson, kindsJson) {
    const props = typeof propsJson === 'string' ? JSON.parse(propsJson) : propsJson;
    const kinds = typeof kindsJson === 'string' ? JSON.parse(kindsJson) : kindsJson;
    const converted = __weConvertUserProperties(props, kinds);
    const current = globalThis.engine.userProperties;
    if (current && typeof current === 'object') {
        for (const k of Object.keys(current)) {
            if (!(k in converted)) delete current[k];
        }
        for (const k in converted) current[k] = converted[k];
    } else {
        globalThis.engine.userProperties = converted;
    }
};

globalThis.__weUpdateScriptProperties = function(id, valuesJson) {
    const rec = globalThis.__weScripts[id];
    if (!rec || !rec.scriptProperties) return;
    const values = typeof valuesJson === 'string' ? JSON.parse(valuesJson) : valuesJson;
    for (const k in values) {
        let v = values[k];
        if (rec.scriptProperties[k] instanceof Vec3 && !(v instanceof Vec3)) v = new Vec3(v);
        rec.scriptProperties[k] = v;
    }
};

globalThis.__weApplyUserProperties = function(id, changedJson, kindsJson) {
    const rec = globalThis.__weScripts[id];
    if (!rec || !rec.applyUserProperties || rec._destroyed) return;
    globalThis.__weCurrentLayer = rec.layer;
    try {
        const changed = typeof changedJson === 'string' ? JSON.parse(changedJson) : changedJson;
        const kinds = typeof kindsJson === 'string' ? JSON.parse(kindsJson) : kindsJson;
        rec.applyUserProperties(__weConvertUserProperties(changed, kinds));
    } catch (_) {}
};

globalThis.__weEvalUpdate = function(id, currentVal) {
    const rec = globalThis.__weScripts[id];
    if (!rec || !rec.update || rec._destroyed) return currentVal;
    globalThis.__weCurrentLayer = rec.layer;
    const layer = rec.layer;
    const bit = __weFieldBits[rec.prop];
    let value = currentVal;
    if (bit && (layer.__dirtyMask & bit) !== 0) {
        layer.__dirtyMask &= ~bit;
        value = layer[rec.prop];
    }
    const res = rec.update(value);
    if (res === undefined) return value;
    storeResult(rec, res);
    return res;
};

(function () {
    const MONTHS_LONG = ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December'];
    const MONTHS_SHORT = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
    const MONTHS_NARROW = ['J', 'F', 'M', 'A', 'M', 'J', 'J', 'A', 'S', 'O', 'N', 'D'];
    const WEEKDAYS_LONG = ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday'];
    const WEEKDAYS_SHORT = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];
    const WEEKDAYS_NARROW = ['S', 'M', 'T', 'W', 'T', 'F', 'S'];
    const pad = (value, size) => String(value).padStart(size || 2, '0');
    const normalizeLocales = (locales) => {
        if (locales === undefined) return ['en-US'];
        const list = Array.isArray(locales) ? locales : [locales];
        const out = [];
        for (const item of list) {
            const text = String(item);
            if (!/^[A-Za-z]{2,3}(?:-[A-Za-z0-9]{2,8})*$/.test(text)) throw new RangeError('Invalid language tag: ' + text);
            out.push(text);
        }
        return out.length > 0 ? out : ['en-US'];
    };
    const canonicalZone = (zone) => {
        const text = String(zone).trim();
        const lower = text.toLowerCase();
        if (lower === 'utc' || lower === 'gmt' || lower === 'etc/utc' || lower === 'etc/gmt') return 'UTC';
        return text;
    };
    const fixedOffset = (zone) => {
        const match = /^(?:UTC|GMT)?([+-])(\d{1,2})(?::?(\d{2}))?$/i.exec(zone);
        if (!match) return undefined;
        const hours = Number(match[2]);
        const minutes = match[3] === undefined ? 0 : Number(match[3]);
        if (hours > 23 || minutes > 59) return null;
        const total = (hours * 60 + minutes) * 60;
        return match[1] === '-' ? -total : total;
    };
    const zoneOffset = (zone, epochMs) => {
        if (!Number.isFinite(epochMs)) return 0;
        if (zone === undefined) {
            const local = globalThis.__weTimeZoneOffset('', epochMs);
            if (typeof local !== 'number' || !Number.isFinite(local)) throw new RangeError('Invalid time zone');
            return Math.round(local);
        }
        const text = canonicalZone(zone);
        if (text === 'UTC') return 0;
        const fixed = fixedOffset(text);
        if (fixed === null) throw new RangeError('Invalid time zone specified: ' + text);
        if (fixed !== undefined) return fixed;
        const offset = globalThis.__weTimeZoneOffset(text, epochMs);
        if (typeof offset !== 'number' || !Number.isFinite(offset)) throw new RangeError('Invalid time zone specified: ' + text);
        return Math.round(offset);
    };
    const zoneAbbreviation = (zone, epochMs) => {
        if (zone === undefined) {
            const abbr = globalThis.__weTimeZoneAbbreviation('', epochMs);
            return typeof abbr === 'string' ? abbr : '';
        }
        const text = canonicalZone(zone);
        if (text === 'UTC') return 'UTC';
        const fixed = fixedOffset(text);
        if (typeof fixed === 'number') {
            const sign = fixed < 0 ? '-' : '+';
            const total = Math.abs(fixed) / 60;
            return 'GMT' + sign + pad(Math.floor(total / 60)) + ':' + pad(Math.floor(total % 60));
        }
        const abbr = globalThis.__weTimeZoneAbbreviation(text, epochMs);
        return typeof abbr === 'string' ? abbr : '';
    };
    const pickLocale = (locales) => {
        const list = normalizeLocales(locales);
        for (const tag of list) {
            const lower = tag.toLowerCase();
            if (lower === 'en' || lower.startsWith('en-')) return tag;
        }
        return 'en-US';
    };
    const hasOwn = (object, key) => Object.prototype.hasOwnProperty.call(object, key);
    const optionString = (options, key, allowed) => {
        if (!hasOwn(options, key) || options[key] === undefined) return undefined;
        const value = String(options[key]);
        if (allowed && allowed.indexOf(value) < 0) throw new RangeError('Invalid value for option ' + key + ': ' + value);
        return value;
    };
    const dateStyleFields = (style, full) => {
        if (style === 'short') return { year: full ? '2-digit' : 'numeric', month: 'numeric', day: 'numeric' };
        if (style === 'medium') return { year: full ? 'numeric' : undefined, month: 'short', day: 'numeric' };
        if (style === 'long') return { year: full ? 'numeric' : undefined, month: 'long', day: 'numeric' };
        if (style === 'full') return { weekday: 'long', year: full ? 'numeric' : undefined, month: 'long', day: 'numeric' };
        throw new RangeError('Invalid dateStyle: ' + style);
    };
    const timeStyleFields = (style, full) => {
        if (style === 'short') return { hour: 'numeric', minute: '2-digit', hour12: true };
        if (style === 'medium') return { hour: 'numeric', minute: '2-digit', second: '2-digit', hour12: true };
        if (style === 'long' || style === 'full') return { hour: 'numeric', minute: '2-digit', second: '2-digit', hour12: true, timeZoneName: 'short' };
        throw new RangeError('Invalid timeStyle: ' + style);
    };
    const normalizeOptions = (options, kind) => {
        const raw = options && typeof options === 'object' ? options : {};
        const out = {};
        for (const key of ['weekday', 'era', 'year', 'month', 'day', 'hour', 'minute', 'second', 'dayPeriod', 'timeZoneName']) {
            out[key] = optionString(raw, key);
        }
        for (const key of ['dateStyle', 'timeStyle']) out[key] = optionString(raw, key);
        if (hasOwn(raw, 'fractionalSecondDigits') && raw.fractionalSecondDigits !== undefined) {
            const digits = Number(raw.fractionalSecondDigits);
            if (!Number.isInteger(digits) || digits < 1 || digits > 3) throw new RangeError('Invalid fractionalSecondDigits');
            out.fractionalSecondDigits = digits;
        }
        if (hasOwn(raw, 'hour12') && raw.hour12 !== undefined) out.hour12 = Boolean(raw.hour12);
        if (hasOwn(raw, 'hourCycle') && raw.hourCycle !== undefined) out.hourCycle = optionString(raw, 'hourCycle', ['h11', 'h12', 'h23', 'h24']);
        if (hasOwn(raw, 'timeZone') && raw.timeZone !== undefined) out.timeZone = String(raw.timeZone);
        if (out.dateStyle !== undefined && (out.year || out.month || out.day || out.weekday || out.era)) {
            throw new TypeError('dateStyle cannot be combined with date fields');
        }
        if (out.timeStyle !== undefined && (out.hour || out.minute || out.second || out.fractionalSecondDigits || out.dayPeriod || out.timeZoneName)) {
            throw new TypeError('timeStyle cannot be combined with time fields');
        }
        if (out.dateStyle !== undefined) Object.assign(out, dateStyleFields(out.dateStyle, true));
        if (out.timeStyle !== undefined) Object.assign(out, timeStyleFields(out.timeStyle, true));
        const hasDate = out.weekday !== undefined || out.era !== undefined || out.year !== undefined || out.month !== undefined || out.day !== undefined;
        const hasTime = out.hour !== undefined || out.minute !== undefined || out.second !== undefined || out.fractionalSecondDigits !== undefined;
        if (kind === 'date') {
            if (!hasDate) {
                out.year = 'numeric'; out.month = 'numeric'; out.day = 'numeric';
            }
            out.hour = undefined; out.minute = undefined; out.second = undefined;
            out.fractionalSecondDigits = undefined; out.dayPeriod = undefined; out.timeZoneName = undefined;
        } else if (kind === 'time') {
            if (!hasTime) {
                out.hour = 'numeric'; out.minute = 'numeric'; out.second = 'numeric';
            }
            out.weekday = undefined; out.era = undefined; out.year = undefined;
            out.month = undefined; out.day = undefined;
        } else if (kind === 'both') {
            if (!hasDate && out.dateStyle === undefined) {
                out.year = 'numeric'; out.month = 'numeric'; out.day = 'numeric';
            }
            if (!hasTime && out.timeStyle === undefined) {
                out.hour = 'numeric'; out.minute = 'numeric'; out.second = 'numeric';
            }
        } else if (!hasDate && !hasTime) {
            out.year = 'numeric'; out.month = 'numeric'; out.day = 'numeric';
        }
        const timePresent = out.hour !== undefined || out.minute !== undefined || out.second !== undefined || out.fractionalSecondDigits !== undefined;
        if (!timePresent && out.timeStyle === undefined) {
            out.hour = undefined;
        } else {
            if (out.hour === undefined) out.hour = 'numeric';
            if (out.minute === undefined && (out.second !== undefined || out.fractionalSecondDigits !== undefined)) out.minute = 'numeric';
        }
        return out;
    };
    const fieldParts = (ms, options, zone) => {
        const offset = zoneOffset(zone, ms);
        const date = new Date(ms + offset * 1000);
        const localeTag = options.__locale.toLowerCase();
        const dayFirst = localeTag === 'en-gb' || localeTag === 'en-au' || localeTag === 'en-nz' || localeTag === 'en-ie';
        const parts = [];
        const push = (type, value) => {
            if (value === undefined || value === null || value === '') return;
            parts.push({ type: type, value: String(value) });
        };
        const literal = (value) => {
            if (value === '') return;
            if (parts.length > 0 && parts[parts.length - 1].type === 'literal') {
                parts[parts.length - 1].value += value;
            } else {
                parts.push({ type: 'literal', value: value });
            }
        };
        const year = date.getUTCFullYear();
        const month = date.getUTCMonth();
        const day = date.getUTCDate();
        const weekday = date.getUTCDay();
        const hour = date.getUTCHours();
        const minute = date.getUTCMinutes();
        const second = date.getUTCSeconds();
        const millis = date.getUTCMilliseconds();
        if (options.weekday !== undefined) {
            push('weekday', options.weekday === 'long' ? WEEKDAYS_LONG[weekday] : options.weekday === 'short' ? WEEKDAYS_SHORT[weekday] : WEEKDAYS_NARROW[weekday]);
            literal(', ');
        }
        if (options.era !== undefined) {
            push('era', year <= 0 ? (options.era === 'long' ? 'Before Christ' : 'BC') : (options.era === 'long' ? 'Anno Domini' : 'AD'));
            literal(' ');
        }
        const monthText = options.month === 'long' ? MONTHS_LONG[month]
            : options.month === 'short' ? MONTHS_SHORT[month]
            : options.month === 'narrow' ? MONTHS_NARROW[month] : undefined;
        if (monthText !== undefined) {
            if (dayFirst && options.day !== undefined) {
                push('day', options.day === '2-digit' ? pad(day) : day);
                literal(' ');
                push('month', monthText);
            } else {
                push('month', monthText);
                if (options.day !== undefined) {
                    literal(' ');
                    push('day', options.day === '2-digit' ? pad(day) : day);
                }
            }
            if (options.year !== undefined) {
                literal(options.year === '2-digit' ? ', ' : ' ');
                push('year', options.year === '2-digit' ? pad(Math.abs(year) % 100) : year);
            }
        } else {
            const pieces = [];
            const addDatePiece = (type, value) => {
                if (pieces.length > 0) pieces.push({ type: 'literal', value: '/' });
                pieces.push({ type: type, value: value });
            };
            if (dayFirst) {
                if (options.day !== undefined) addDatePiece('day', options.day === '2-digit' ? pad(day) : day);
                if (options.month !== undefined) addDatePiece('month', options.month === '2-digit' ? pad(month + 1) : month + 1);
                if (options.year !== undefined) addDatePiece('year', options.year === '2-digit' ? pad(Math.abs(year) % 100) : year);
            } else {
                if (options.month !== undefined) addDatePiece('month', options.month === '2-digit' ? pad(month + 1) : month + 1);
                if (options.day !== undefined) addDatePiece('day', options.day === '2-digit' ? pad(day) : day);
                if (options.year !== undefined) addDatePiece('year', options.year === '2-digit' ? pad(Math.abs(year) % 100) : year);
            }
            for (const piece of pieces) {
                if (piece.type === 'literal') literal(piece.value);
                else push(piece.type, piece.value);
            }
        }
        const hasTime = options.hour !== undefined || options.minute !== undefined || options.second !== undefined || options.fractionalSecondDigits !== undefined;
        if (hasTime) {
            if (parts.length > 0) literal(', ');
            let hourCycle = options.hourCycle;
            if (options.hour12 === true) hourCycle = 'h12';
            else if (options.hour12 === false) hourCycle = 'h23';
            if (hourCycle === undefined) hourCycle = dayFirst ? 'h23' : 'h12';
            if (hourCycle === 'h11' || hourCycle === 'h12') {
                let shown = hour % 12;
                if (hourCycle === 'h12' && shown === 0) shown = 12;
                push('hour', options.hour === '2-digit' ? pad(shown, 2) : shown);
            } else {
                let shown = hour;
                if (hourCycle === 'h24' && shown === 0) shown = 24;
                push('hour', options.hour === '2-digit' ? pad(shown, 2) : shown);
            }
            if (options.minute !== undefined) {
                literal(':');
                push('minute', options.minute === '2-digit' || options.hour !== undefined ? pad(minute) : minute);
            }
            if (options.second !== undefined) {
                literal(':');
                push('second', options.second === '2-digit' || options.minute !== undefined || options.hour !== undefined ? pad(second) : second);
            }
            if (options.fractionalSecondDigits !== undefined) {
                literal('.');
                const digits = options.fractionalSecondDigits;
                push('fractionalSecond', pad(millis, 3).slice(0, digits));
            }
            if ((hourCycle === 'h11' || hourCycle === 'h12') && options.dayPeriod === undefined) {
                literal(' ');
                push('dayPeriod', hour < 12 ? 'AM' : 'PM');
            } else if (options.dayPeriod !== undefined) {
                literal(' ');
                const period = hour < 12 ? 'AM' : 'PM';
                push('dayPeriod', options.dayPeriod === 'narrow' ? period[0] : period);
            }
            if (options.timeZoneName !== undefined) {
                literal(' ');
                push('timeZoneName', zoneAbbreviation(zone, ms));
            }
        }
        return parts;
    };
    const makeFormatter = (locales, options, kind) => {
        const instance = Object.create(__weDateTimeFormat.prototype);
        instance.__locale = pickLocale(locales);
        instance.__options = normalizeOptions(options, kind);
        instance.__raw = options && typeof options === 'object' ? options : {};
        if (instance.__options.timeZone !== undefined) zoneOffset(instance.__options.timeZone, 0);
        return instance;
    };
    function __weDateTimeFormat(locales, options) {
        if (!(this instanceof __weDateTimeFormat)) return new __weDateTimeFormat(locales, options);
        const made = makeFormatter(locales, options, undefined);
        this.__locale = made.__locale;
        this.__options = made.__options;
        this.__raw = made.__raw;
    }
    __weDefine(__weDateTimeFormat.prototype, {
        format(value) {
            const ms = value === undefined ? Date.now() : Number(new Date(value instanceof Date ? value.getTime() : value));
            if (!Number.isFinite(ms)) return 'Invalid Date';
            const parts = fieldParts(ms, Object.assign({}, this.__options, { __locale: this.__locale }), this.__options.timeZone);
            return parts.map((part) => part.value).join('');
        },
        formatToParts(value) {
            const ms = value === undefined ? Date.now() : Number(new Date(value instanceof Date ? value.getTime() : value));
            if (!Number.isFinite(ms)) throw new RangeError('Invalid time value');
            return fieldParts(ms, Object.assign({}, this.__options, { __locale: this.__locale }), this.__options.timeZone);
        },
        formatRange(start, end) {
            return this.format(start) + ' \u2013 ' + this.format(end);
        },
        resolvedOptions() {
            const out = {
                locale: this.__locale,
                calendar: 'gregory',
                numberingSystem: 'latn',
                timeZone: this.__options.timeZone !== undefined
                    ? canonicalZone(this.__options.timeZone)
                    : canonicalZone(globalThis.__weLocalTimeZoneName()),
            };
            for (const key of ['weekday', 'era', 'year', 'month', 'day', 'hour', 'minute', 'second', 'fractionalSecondDigits', 'dayPeriod', 'timeZoneName', 'dateStyle', 'timeStyle']) {
                if (this.__raw[key] !== undefined) out[key] = this.__options[key] !== undefined ? this.__options[key] : this.__raw[key];
            }
            if (this.__options.hour !== undefined) {
                const localeTag = this.__locale.toLowerCase();
                const default12 = !(localeTag === 'en-gb' || localeTag === 'en-au' || localeTag === 'en-nz' || localeTag === 'en-ie');
                let hourCycle = this.__options.hourCycle;
                if (this.__options.hour12 === true) hourCycle = 'h12';
                else if (this.__options.hour12 === false) hourCycle = 'h23';
                if (hourCycle === undefined) hourCycle = default12 ? 'h12' : 'h23';
                out.hourCycle = hourCycle;
                out.hour12 = hourCycle === 'h11' || hourCycle === 'h12';
            }
            return out;
        },
    });
    __weDateTimeFormat.supportedLocalesOf = function (locales) {
        const list = normalizeLocales(locales);
        return list.filter((tag) => {
            const lower = tag.toLowerCase();
            return lower === 'en' || lower.startsWith('en-');
        });
    };
    globalThis.Intl = globalThis.Intl || {};
    globalThis.Intl.DateTimeFormat = __weDateTimeFormat;
    const dateLocale = (kind, value, locales, options) => {
        const ms = value instanceof Date ? value.getTime() : NaN;
        if (!Number.isFinite(ms)) return 'Invalid Date';
        const formatter = makeFormatter(locales, options, kind);
        const parts = fieldParts(ms, Object.assign({}, formatter.__options, { __locale: formatter.__locale }), formatter.__options.timeZone);
        return parts.map((part) => part.value).join('');
    };
    __weDefine(Date.prototype, {
        toLocaleString(locales, options) {
            return dateLocale('both', this, locales, options);
        },
        toLocaleDateString(locales, options) {
            return dateLocale('date', this, locales, options);
        },
        toLocaleTimeString(locales, options) {
            return dateLocale('time', this, locales, options);
        },
    });
})();
