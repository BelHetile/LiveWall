const WEEKDAYS = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS = [
  "January", "February", "March", "April", "May", "June",
  "July", "August", "September", "October", "November", "December",
];
const DATE_PARTS = ["weekday", "year", "month", "day"];
const TIME_PARTS = ["hour", "minute", "second"];

const padded = value => String(value).padStart(2, "0");
const digits = (value, style) => (style === "2-digit" ? padded(value % 100) : String(value));
const word = (list, index, style) => (style === "long" ? list[index] : list[index].slice(0, style === "narrow" ? 1 : 3));

function dateText(date, note) {
  const weekday = note.weekday && word(WEEKDAYS, date.getDay(), note.weekday);
  const day = note.day && digits(date.getDate(), note.day);
  const year = note.year && digits(date.getFullYear(), note.year);
  const join = (list, gap) => list.filter(Boolean).join(gap);
  if (["long", "short", "narrow"].includes(note.month)) {
    const head = join([word(MONTHS, date.getMonth(), note.month), day], " ");
    return join([weekday, join([head, year], day ? ", " : " ")], ", ");
  }
  const month = note.month && digits(date.getMonth() + 1, note.month);
  return join([weekday, join([month, day, year], "/")], ", ");
}

function timeText(date, note, locale) {
  const american = locale === undefined || String(locale).toLowerCase().endsWith("us");
  const half = note.hour12 ?? (note.hourCycle === undefined ? american : note.hourCycle.startsWith("h1"));
  const hour = half ? date.getHours() % 12 || 12 : date.getHours();
  const list = [];
  if (note.hour) list.push(note.hour === "2-digit" || !half ? padded(hour) : String(hour));
  if (note.minute) list.push(padded(date.getMinutes()));
  if (note.second) list.push(padded(date.getSeconds()));
  return list.join(":") + (half && note.hour ? (date.getHours() < 12 ? " AM" : " PM") : "");
}

function localized(name, date, time) {
  Object.defineProperty(Date.prototype, name, {
    value(locale, options = {}) {
      const asked = [...DATE_PARTS, ...TIME_PARTS].some(part => part in options);
      const plain = names => Object.fromEntries(names.map(part => [part, part === "weekday" ? undefined : "numeric"]));
      const note = asked ? options : { ...(date ? plain(DATE_PARTS) : {}), ...(time ? plain(TIME_PARTS) : {}), ...options };
      const parts = [DATE_PARTS.some(part => note[part]) && dateText(this, note)];
      if (TIME_PARTS.some(part => note[part])) parts.push(timeText(this, note, locale));
      return parts.filter(Boolean).join(", ");
    },
    writable: true,
    configurable: true,
  });
}

localized("toLocaleDateString", true, false);
localized("toLocaleTimeString", false, true);
localized("toLocaleString", true, true);
