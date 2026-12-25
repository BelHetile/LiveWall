//# WEMath
export const deg2rad = Math.PI / 180;
export const rad2deg = 180 / Math.PI;

export function mix(from, to, amount) {
  return from + (to - from) * amount;
}

export function smoothStep(low, high, value) {
  const amount = Math.max(0, Math.min(1, (value - low) / (high - low)));
  return amount * amount * (3 - 2 * amount);
}
//# WEVector
export function angleVector2(angle) {
  return new Vec2(Math.cos(angle * Math.PI / 180), Math.sin(angle * Math.PI / 180));
}

export function vectorAngle2(way) {
  return Math.atan2(way.y, way.x) * 180 / Math.PI;
}
//# WEColor
export function normalizeColor(color) {
  return new Vec3(color).divide(255);
}

export function expandColor(color) {
  return new Vec3(color).multiply(255);
}

export function rgb2hsv(color) {
  const { x: red, y: green, z: blue } = color;
  const [top, bottom] = [Math.max(red, green, blue), Math.min(red, green, blue)];
  const span = top - bottom;
  let hue = 0;
  if (span > 0) {
    if (top === red) hue = ((green - blue) / span + 6) % 6;
    else if (top === green) hue = (blue - red) / span + 2;
    else hue = (red - green) / span + 4;
  }
  return new Vec3(hue / 6, top > 0 ? span / top : 0, top);
}

export function hsv2rgb(color) {
  const { x: hue, y: saturation, z: value } = color;
  const channel = shift => {
    const place = (((shift + hue * 6) % 6) + 6) % 6;
    return value - value * saturation * Math.max(0, Math.min(place, 4 - place, 1));
  };
  return new Vec3(channel(5), channel(3), channel(1));
}
