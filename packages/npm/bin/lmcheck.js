#!/usr/bin/env node
import { spawnSync } from "node:child_process";
import { findBinary } from "../dist/binary.js";

try {
  const { status, error } = spawnSync(findBinary(), process.argv.slice(2), { stdio: "inherit", windowsHide: true });
  if (error) throw error;
  process.exitCode = status ?? 2;
} catch (error) {
  console.error(`error: ${error.message}`);
  process.exitCode = 2;
}
