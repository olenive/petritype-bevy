// Where the tests keep what the report is written from: `measurements/`
// beside this project, ignored by git, one JSON file per test and engine.

const { mkdirSync, writeFileSync } = require("node:fs");
const path = require("node:path");

const measurements = path.resolve(__dirname, "../measurements");

/** Writes `value` as `measurements/<name>-<engine>.json`. */
function keep(name, engine, value) {
  mkdirSync(measurements, { recursive: true });
  const file = path.join(measurements, `${name}-${engine}.json`);
  writeFileSync(file, `${JSON.stringify(value, null, 2)}\n`);
  return file;
}

/** Writes bytes as `measurements/<name>-<engine>.<extension>`. */
function keepFile(name, engine, extension, bytes) {
  mkdirSync(measurements, { recursive: true });
  const file = path.join(measurements, `${name}-${engine}.${extension}`);
  writeFileSync(file, bytes);
  return file;
}

module.exports = { measurements, keep, keepFile };
