const AXES = ["x", "y", "z", "w"];
const DEGREES = 180 / Math.PI;
const RADIANS = Math.PI / 180;
const NEAR = 1e-5;

function numbers(values) {
  const list = [];
  for (const value of values) {
    if (value === undefined || value === null) continue;
    if (typeof value === "string") list.push(...value.trim().split(/\s+/).map(Number));
    else if (Array.isArray(value)) list.push(...value.map(Number));
    else if (typeof value === "object") list.push(...AXES.filter(axis => axis in value).map(axis => Number(value[axis])));
    else list.push(Number(value));
  }
  return list;
}

function part(value, axis, missing) {
  return typeof value === "object" && value !== null ? Number(value[axis] ?? missing) : Number(value);
}

class Vector {
  constructor(size, values) {
    const list = numbers(values);
    const whole = list.length === 1 && typeof values[0] === "number";
    for (let index = 0; index < size; index++) this[AXES[index]] = whole ? list[0] : (list[index] ?? 0);
  }

  each(change) {
    const out = new this.constructor(0);
    for (const axis in out) out[axis] = change(this[axis], axis);
    return out;
  }

  sum(change) {
    let total = 0;
    for (const axis of AXES) if (axis in this) total += change(this[axis], axis);
    return total;
  }

  copy() { return this.each(own => own); }
  length() { return Math.sqrt(this.lengthSqr()); }
  lengthSqr() { return this.sum(own => own * own); }
  distance(other) { return this.subtract(other).length(); }
  distanceSqr(other) { return this.subtract(other).lengthSqr(); }
  dot(other) { return this.sum((own, axis) => own * part(other, axis, 0)); }
  equals(other) { return other instanceof this.constructor && this.sum((own, axis) => Math.abs(own - other[axis]) < NEAR ? 0 : 1) === 0; }
  isFinite() { return this.sum(own => Number.isFinite(own) ? 0 : 1) === 0; }

  normalize() {
    const length = this.length();
    return length > 0 ? this.divide(length) : this.copy();
  }

  negate() { return this.each(own => -own); }
  add(value) { return this.each((own, axis) => own + part(value, axis, 0)); }
  subtract(value) { return this.each((own, axis) => own - part(value, axis, 0)); }
  multiply(value) { return this.each((own, axis) => own * part(value, axis, 1)); }
  divide(value) { return this.each((own, axis) => own / part(value, axis, 1)); }
  min(value) { return this.each((own, axis) => Math.min(own, part(value, axis, own))); }
  max(value) { return this.each((own, axis) => Math.max(own, part(value, axis, own))); }
  clamp(low, high) { return this.max(low).min(high); }
  abs() { return this.each(Math.abs); }
  sign() { return this.each(Math.sign); }
  round() { return this.each(Math.round); }
  floor() { return this.each(Math.floor); }
  ceil() { return this.each(Math.ceil); }
  fract() { return this.each(own => own - Math.floor(own)); }
  mix(other, amount) { return this.each((own, axis) => own + (part(other, axis, own) - own) * part(amount, axis, 0)); }
  step(edge) { return this.each((own, axis) => own < part(edge, axis, 0) ? 0 : 1); }

  mod(value) {
    return this.each((own, axis) => {
      const size = part(value, axis, 1);
      return own - size * Math.floor(own / size);
    });
  }

  smoothStep(low, high) {
    return this.each((own, axis) => {
      const from = part(low, axis, 0);
      const amount = Math.max(0, Math.min(1, (own - from) / (part(high, axis, 1) - from)));
      return amount * amount * (3 - 2 * amount);
    });
  }

  project(other) {
    const size = other.lengthSqr();
    return size > 0 ? other.multiply(this.dot(other) / size) : other.multiply(0);
  }

  reflect(normal) { return this.subtract(normal.multiply(2 * this.dot(normal))); }
  toString() { return AXES.filter(axis => axis in this).map(axis => this[axis]).join(" "); }
  toConfigString() { return this.toString(); }
  toJSON() { return this.toString(); }
}

class Vec2 extends Vector {
  constructor(...values) { super(2, values); }
  perpendicular() { return new Vec2(this.y, -this.x); }
  angle() { return Math.atan2(this.y, this.x) * DEGREES; }
  angleBetween(other) { return Math.atan2(this.x * other.y - this.y * other.x, this.dot(other)) * DEGREES; }

  rotate(angle) {
    const [cos, sin] = [Math.cos(angle * RADIANS), Math.sin(angle * RADIANS)];
    return new Vec2(this.x * cos - this.y * sin, this.x * sin + this.y * cos);
  }
}

class Vec3 extends Vector {
  constructor(...values) { super(3, values); }

  static fromSpherical(length, polar, around) {
    const [tilt, turn] = [polar * RADIANS, around * RADIANS];
    const flat = length * Math.sin(tilt);
    return new Vec3(flat * Math.cos(turn), length * Math.cos(tilt), flat * Math.sin(turn));
  }

  toSpherical() {
    const length = this.length();
    if (length === 0) return new Vec3(0);
    return new Vec3(length, Math.acos(this.y / length) * DEGREES, Math.atan2(this.z, this.x) * DEGREES);
  }

  cross(other) {
    return new Vec3(
      this.y * other.z - this.z * other.y,
      this.z * other.x - this.x * other.z,
      this.x * other.y - this.y * other.x,
    );
  }

  angleBetween(other) {
    const size = this.length() * other.length();
    return size > 0 ? Math.acos(Math.max(-1, Math.min(1, this.dot(other) / size))) * DEGREES : 0;
  }

  refract(normal, ratio) {
    const along = this.dot(normal);
    const rest = 1 - ratio * ratio * (1 - along * along);
    return rest < 0 ? new Vec3(0) : this.multiply(ratio).subtract(normal.multiply(ratio * along + Math.sqrt(rest)));
  }
}

class Vec4 extends Vector {
  constructor(...values) { super(4, values); }
}

class Matrix {
  constructor(side, value) {
    const given = value === undefined ? [] : numbers([value.m ?? value]);
    this.m = Array.from({ length: side * side }, (_, cell) => given[cell] ?? (cell % (side + 1) === 0 ? 1 : 0));
  }

  get side() { return this.m.length === 16 ? 4 : 3; }
  made(cells) { return new this.constructor(cells); }
  copy() { return this.made(this.m); }
  add(other) { return this.made(this.m.map((cell, index) => cell + other.m[index])); }
  subtract(other) { return this.made(this.m.map((cell, index) => cell - other.m[index])); }
  equals(other) { return other instanceof this.constructor && this.m.every((cell, index) => Math.abs(cell - other.m[index]) < NEAR); }
  toString() { return this.m.join(" "); }
  toJSON() { return this.toString(); }

  column(index) {
    const start = index * this.side;
    return new Vec3(this.m[start], this.m[start + 1], this.m[start + 2]);
  }

  right() { return this.column(0); }
  up() { return this.column(1); }
  forward() { return this.column(2); }

  multiply(value) {
    const side = this.side;
    if (typeof value === "number") return this.made(this.m.map(cell => cell * value));
    const row = (cells, at, start) => {
      let total = 0;
      for (let index = 0; index < side; index++) total += this.m[index * side + at] * cells[start + index];
      return total;
    };
    if (value instanceof Matrix) {
      return this.made(this.m.map((_, cell) => row(value.m, cell % side, Math.floor(cell / side) * side)));
    }
    const cells = AXES.slice(0, side).map(axis => value[axis] ?? 0);
    return new value.constructor(...cells.map((_, at) => row(cells, at, 0)));
  }

  transpose() {
    const side = this.side;
    return this.made(this.m.map((_, cell) => this.m[(cell % side) * side + Math.floor(cell / side)]));
  }

  solve() {
    const side = this.side;
    const rows = Array.from({ length: side }, (_, row) => {
      const own = Array.from({ length: side }, (_, column) => this.m[column * side + row]);
      return own.concat(own.map((_, column) => (column === row ? 1 : 0)));
    });
    let size = 1;
    for (let at = 0; at < side; at++) {
      let best = at;
      for (let row = at + 1; row < side; row++) if (Math.abs(rows[row][at]) > Math.abs(rows[best][at])) best = row;
      const pivot = rows[best][at];
      if (Math.abs(pivot) < 1e-12) return { size: 0, inverse: this.made([]) };
      if (best !== at) [rows[at], rows[best], size] = [rows[best], rows[at], -size];
      size *= pivot;
      rows[at] = rows[at].map(cell => cell / pivot);
      for (let row = 0; row < side; row++) {
        const factor = rows[row][at];
        if (row !== at && factor !== 0) rows[row] = rows[row].map((cell, column) => cell - factor * rows[at][column]);
      }
    }
    return { size, inverse: this.made(this.m.map((_, cell) => rows[cell % side][side + Math.floor(cell / side)])) };
  }

  determinant() { return this.solve().size; }
  inverse() { return this.solve().inverse; }
}

class Mat4 extends Matrix {
  constructor(value) { super(4, value); }
  static identity() { return new Mat4(); }

  static fromTranslation(place) {
    const out = new Mat4();
    [out.m[12], out.m[13], out.m[14]] = [place.x, place.y, place.z ?? 0];
    return out;
  }

  static fromScale(value) {
    const out = new Mat4();
    [out.m[0], out.m[5], out.m[10]] = ["x", "y", "z"].map(axis => part(value, axis, 1));
    return out;
  }

  static fromRotation(angle, axis) {
    const { x, y, z } = axis.normalize();
    const [cos, sin] = [Math.cos(angle * RADIANS), Math.sin(angle * RADIANS)];
    const rest = 1 - cos;
    return new Mat4([
      cos + x * x * rest, y * x * rest + z * sin, z * x * rest - y * sin, 0,
      x * y * rest - z * sin, cos + y * y * rest, z * y * rest + x * sin, 0,
      x * z * rest + y * sin, y * z * rest - x * sin, cos + z * z * rest, 0,
      0, 0, 0, 1,
    ]);
  }

  static fromEuler(x, y, z) {
    const angles = typeof x === "object" ? x : new Vec3(x, y, z);
    const turn = (angle, ...axis) => Mat4.fromRotation(angle, new Vec3(...axis));
    return turn(angles.z, 0, 0, 1).multiply(turn(angles.y, 0, 1, 0)).multiply(turn(angles.x, 1, 0, 0));
  }

  static fromBasis(right, up, forward) {
    return new Mat4([right.x, right.y, right.z, 0, up.x, up.y, up.z, 0, forward.x, forward.y, forward.z, 0, 0, 0, 0, 1]);
  }

  static lookAt(eye, center, up) {
    const back = eye.subtract(center).normalize();
    const right = up.cross(back).normalize();
    return Mat4.fromBasis(right, back.cross(right), back).transpose().multiply(Mat4.fromTranslation(eye.negate()));
  }

  static compose(place, angles, size) {
    return Mat4.fromTranslation(place).multiply(Mat4.fromEuler(angles)).multiply(Mat4.fromScale(size));
  }

  translation(place) {
    if (place === undefined) return this.column(3);
    [this.m[12], this.m[13], this.m[14]] = [place.x, place.y, place.z ?? this.m[14]];
    return this;
  }

  translate(place) { return this.multiply(Mat4.fromTranslation(place)); }
  rotate(angle, axis) { return this.multiply(Mat4.fromRotation(angle, axis)); }
  scale(value) { return this.multiply(Mat4.fromScale(value)); }

  transformPoint(place) {
    const out = this.multiply(new Vec4(place.x, place.y, place.z ?? 0, 1));
    return new Vec3(out.x, out.y, out.z);
  }

  transformDirection(way) {
    const out = this.multiply(new Vec4(way.x, way.y, way.z ?? 0, 0));
    return new Vec3(out.x, out.y, out.z);
  }

  extractEuler() {
    const [right, up, forward] = [this.right(), this.up(), this.forward()].map(axis => axis.normalize());
    const tilt = Math.atan2(-right.z, Math.hypot(up.z, forward.z));
    const flat = Math.hypot(up.z, forward.z) > NEAR;
    const x = flat ? Math.atan2(up.z, forward.z) : Math.atan2(-forward.y, up.y);
    return new Vec3(x, tilt, flat ? Math.atan2(right.y, right.x) : 0).multiply(DEGREES);
  }

  normalMatrix() { return Mat3.fromMat4(this).inverse().transpose(); }

  decompose() {
    const scale = new Vec3(this.right().length(), this.up().length(), this.forward().length());
    if (this.determinant() < 0) scale.x = -scale.x;
    const turn = this.multiply(Mat4.fromScale(new Vec3(1).divide(scale)));
    return { translation: this.translation(), rotation: turn.extractEuler(), scale };
  }
}

class Mat3 extends Matrix {
  constructor(value) { super(3, value); }
  static identity() { return new Mat3(); }
  static fromTranslation(place) { return new Mat3([1, 0, 0, 0, 1, 0, place.x, place.y, 1]); }
  static fromScale(value) { return new Mat3([part(value, "x", 1), 0, 0, 0, part(value, "y", 1), 0, 0, 0, 1]); }

  static fromRotation(angle) {
    const [cos, sin] = [Math.cos(angle * RADIANS), Math.sin(angle * RADIANS)];
    return new Mat3([cos, sin, 0, -sin, cos, 0, 0, 0, 1]);
  }

  static fromBasis(right, up) { return new Mat3([right.x, right.y, 0, up.x, up.y, 0, 0, 0, 1]); }
  static fromMat4({ m }) { return new Mat3([m[0], m[1], m[2], m[4], m[5], m[6], m[8], m[9], m[10]]); }

  static compose(place, angle, size) {
    return Mat3.fromTranslation(place).multiply(Mat3.fromRotation(angle)).multiply(Mat3.fromScale(size));
  }

  translation(place) {
    if (place === undefined) return new Vec2(this.m[6], this.m[7]);
    [this.m[6], this.m[7]] = [place.x, place.y];
    return this;
  }

  angle() { return Math.atan2(this.m[1], this.m[0]) * DEGREES; }
  translate(place) { return this.multiply(Mat3.fromTranslation(place)); }
  rotate(angle) { return this.multiply(Mat3.fromRotation(angle)); }
  scale(value) { return this.multiply(Mat3.fromScale(value)); }
  transformPoint(place) { return new Vec2(this.multiply(new Vec3(place.x, place.y, 1))); }
  transformDirection(way) { return new Vec2(this.multiply(new Vec3(way.x, way.y, 0))); }

  decompose() {
    const scale = new Vec2(this.right().length(), this.up().length());
    if (this.determinant() < 0) scale.y = -scale.y;
    return { translation: this.translation(), rotation: this.angle(), scale };
  }
}

Object.assign(globalThis, { Vec2, Vec3, Vec4, Mat3, Mat4 });
