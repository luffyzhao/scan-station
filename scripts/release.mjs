#!/usr/bin/env node

import { execFileSync } from "node:child_process";
import { writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const rootDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const versionFiles = [
  "package.json",
  "package-lock.json",
  "src-tauri/Cargo.toml",
  "src-tauri/Cargo.lock",
  "src-tauri/tauri.conf.json",
  ".release-please-manifest.json",
];

const usage = `用法：
  pnpm release                 # 最新 main 版本的 patch 号 +1
  pnpm release -- 0.5.0        # 指定版本

脚本会基于最新 origin/main 创建 ci/release-X.Y.Z 分支，更新 6 个文件中的
7 处项目版本，然后提交、推送分支并创建目标为 main 的 Pull Request。
执行前需要干净的 Git 工作区，以及已登录的 GitHub CLI（gh）。`;

function fail(message) {
  console.error(`错误：${message}`);
  process.exit(1);
}

function run(command, arguments_) {
  return execFileSync(command, arguments_, {
    cwd: rootDir,
    encoding: "utf8",
    maxBuffer: 10 * 1024 * 1024,
    stdio: ["ignore", "pipe", "inherit"],
  });
}

function git(...arguments_) {
  return run("git", arguments_).trim();
}

function gh(...arguments_) {
  return run("gh", arguments_).trim();
}

function readBase(relativePath) {
  return run("git", ["show", `origin/main:${relativePath}`]);
}

function parseArguments(argv) {
  const arguments_ = argv.filter((argument) => argument !== "--");
  if (arguments_.length > 1 || arguments_[0]?.startsWith("-")) {
    fail(usage);
  }
  return arguments_[0];
}

function parseSemver(version) {
  const match = version.match(
    /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$/,
  );
  if (!match) {
    fail(`无效的语义化版本号“${version}”，应为 x.y.z，例如 0.4.1 或 0.5.0-rc.1。`);
  }

  const core = match.slice(1, 4).map(Number);
  if (core.some((part) => !Number.isSafeInteger(part))) {
    fail(`版本号“${version}”的数字超出支持范围。`);
  }

  if (match[4]) {
    for (const identifier of match[4].split(".")) {
      if (/^\d+$/.test(identifier) && /^0\d+/.test(identifier)) {
        fail(`预发布版本“${version}”的数字标识符不能有前导零。`);
      }
    }
  }
  return core;
}

function nextPatchVersion(version) {
  const [major, minor, patch] = parseSemver(version);
  return `${major}.${minor}.${patch + 1}`;
}

function commitTypeForVersions(currentVersion, targetVersion) {
  const current = parseSemver(currentVersion);
  const target = parseSemver(targetVersion);
  return current[0] !== target[0] || current[1] !== target[1] ? "feat" : "fix";
}

function updateJson(relativePath, update) {
  const original = readBase(relativePath);
  const data = JSON.parse(original);
  const previousVersions = update(data);
  const eol = original.includes("\r\n") ? "\r\n" : "\n";
  const updated = `${JSON.stringify(data, null, 2).replaceAll("\n", eol)}${eol}`;
  return { relativePath, previousVersions, updated };
}

function updateCargoToml(targetVersion) {
  const relativePath = "src-tauri/Cargo.toml";
  const original = readBase(relativePath);
  const packageSection = original.match(/^\[package\][ \t]*\r?$([\s\S]*?)(?=^\[|$(?![\s\S]))/m);
  const versionMatch = packageSection?.[0].match(/^version[ \t]*=[ \t]*"([^"]+)"[ \t]*\r?$/m);
  if (!versionMatch) fail(`${relativePath} 中找不到 [package] 的 version。`);

  const updated = original.replace(versionMatch[0], versionMatch[0].replace(versionMatch[1], targetVersion));
  return { relativePath, previousVersions: [versionMatch[1]], updated };
}

function updateCargoLock(targetVersion) {
  const relativePath = "src-tauri/Cargo.lock";
  const original = readBase(relativePath);
  const packageBlocks = original.split(/(?=^\[\[package\]\][ \t]*\r?$)/m);
  const matchingBlocks = packageBlocks.filter((block) => /^name[ \t]*=[ \t]*"scan-station"[ \t]*\r?$/m.test(block));
  if (matchingBlocks.length !== 1) {
    fail(`${relativePath} 中应有且仅有一个 scan-station 包，实际找到 ${matchingBlocks.length} 个。`);
  }

  const block = matchingBlocks[0];
  const versionMatch = block.match(/^version[ \t]*=[ \t]*"([^"]+)"[ \t]*\r?$/m);
  if (!versionMatch) fail(`${relativePath} 的 scan-station 包中找不到 version。`);

  const updatedBlock = block.replace(versionMatch[0], versionMatch[0].replace(versionMatch[1], targetVersion));
  return {
    relativePath,
    previousVersions: [versionMatch[1]],
    updated: original.replace(block, updatedBlock),
  };
}

function collectChanges(currentVersion, targetVersion) {
  const changes = [
    updateJson("package.json", (data) => {
      if (typeof data.version !== "string") fail("package.json 中找不到 version。");
      const previous = data.version;
      data.version = targetVersion;
      return [previous];
    }),
    updateJson("package-lock.json", (data) => {
      if (typeof data.version !== "string" || typeof data.packages?.[""]?.version !== "string") {
        fail("package-lock.json 中找不到根项目的两处 version。");
      }
      const previousVersions = [data.version, data.packages[""].version];
      data.version = targetVersion;
      data.packages[""].version = targetVersion;
      return previousVersions;
    }),
    updateCargoToml(targetVersion),
    updateCargoLock(targetVersion),
    updateJson("src-tauri/tauri.conf.json", (data) => {
      if (typeof data.version !== "string") fail("src-tauri/tauri.conf.json 中找不到 version。");
      const previous = data.version;
      data.version = targetVersion;
      return [previous];
    }),
    updateJson(".release-please-manifest.json", (data) => {
      if (typeof data["."] !== "string") fail('.release-please-manifest.json 中找不到 "." 版本。');
      const previous = data["."];
      data["."] = targetVersion;
      return [previous];
    }),
  ];

  const currentVersions = changes.flatMap((change) => change.previousVersions);
  if (!currentVersions.every((version) => version === currentVersion)) {
    const details = changes.flatMap((change) =>
      change.previousVersions.map((version) => `  ${change.relativePath}: ${version}`),
    );
    fail(`origin/main 的现有版本不一致，请先检查：\n${details.join("\n")}`);
  }
  return changes;
}

const requestedVersion = parseArguments(process.argv.slice(2));

try {
  if (git("status", "--porcelain")) {
    fail("工作区有未提交变更。请先提交或暂存到别处，再执行发版。");
  }

  gh("auth", "status");
  git("fetch", "origin", "main");

  const packageJson = JSON.parse(readBase("package.json"));
  if (typeof packageJson.version !== "string") fail("origin/main 的 package.json 中找不到 version。");
  const currentVersion = packageJson.version;
  const targetVersion = (requestedVersion ?? nextPatchVersion(currentVersion)).replace(/^v/, "");
  parseSemver(targetVersion);
  const commitType = commitTypeForVersions(currentVersion, targetVersion);
  if (targetVersion === currentVersion) fail(`origin/main 已是 ${currentVersion}，无需重复发版。`);

  const branchName = `ci/release-${targetVersion}`;
  if (git("branch", "--list", branchName)) fail(`本地分支 ${branchName} 已存在。`);
  if (git("ls-remote", "--heads", "origin", `refs/heads/${branchName}`)) {
    fail(`远程分支 ${branchName} 已存在。`);
  }

  const changes = collectChanges(currentVersion, targetVersion);
  console.log(`基线：origin/main（${currentVersion}）`);
  console.log(`目标版本：${targetVersion}`);
  console.log(`发版分支：${branchName}`);

  git("switch", "-c", branchName, "origin/main");
  for (const change of changes) {
    writeFileSync(path.join(rootDir, change.relativePath), change.updated);
  }
  console.log(`已更新 6 个文件中的 ${changes.flatMap((change) => change.previousVersions).length} 处版本。`);

  git("add", "--", ...versionFiles);
  git("diff", "--cached", "--check");
  git(
    "commit",
    "-m",
    `${commitType}: 发布 ${targetVersion} 版本`,
    "-m",
    "Co-Authored-By: Luffy Zhao <luffyzhao@vip.126.com>",
  );
  git("push", "--set-upstream", "origin", branchName);

  const pullRequestBody = [
    "## 发版内容",
    "",
    "- 基于最新 `origin/main` 创建。",
    `- 将 6 个文件中的 7 处项目版本从 \`${currentVersion}\` 更新为 \`${targetVersion}\`。`,
    "",
    "Generated with [Luffy Zhao](https://github.com/luffyzhao)",
  ].join("\n");
  const pullRequestUrl = gh(
    "pr",
    "create",
    "--base",
    "main",
    "--head",
    branchName,
    "--title",
    `chore(main):release ${targetVersion}`,
    "--body",
    pullRequestBody,
  );

  console.log(`\n发版提交已推送，Pull Request 已创建：\n${pullRequestUrl}`);
} catch (error) {
  fail(`执行失败，请检查当前分支、git status 和远程分支后处理。\n${error.message}`);
}
