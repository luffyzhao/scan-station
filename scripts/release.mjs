#!/usr/bin/env node

import { execFileSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const rootDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

const usage = `用法：
  pnpm release                 # 最新 main 版本的 patch 号 +1
  pnpm release -- 0.5.0        # 指定预期版本

脚本会基于最新 origin/main 创建 ci/release-X.Y.Z 分支，提交一个
fix: 或 feat: 空提交，推送分支并创建目标为 main 的普通 Pull Request。
合并该 PR 后运行 Version and Release，让 Release Please 创建正式 Release PR；
合并 Release PR 后再次运行工作流，创建 Release 并触发构建。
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

  console.log(`基线：origin/main（${currentVersion}）`);
  console.log(`预期版本：${targetVersion}（最终版本由 Release Please 根据提交计算）`);
  console.log(`发版分支：${branchName}`);
  console.log(`提交类型：${commitType}`);

  git("switch", "-c", branchName, "origin/main");
  git(
    "commit",
    "--allow-empty",
    "-m",
    `${commitType}: 发布 ${targetVersion} 版本`,
    "-m",
    "Co-Authored-By: Luffy Zhao <luffyzhao@vip.126.com>",
  );
  git("push", "--set-upstream", "origin", branchName);

  const pullRequestUrl = gh("pr", "create", "--base", "main", "--head", branchName, "--fill");

  console.log(`\n发版触发提交已推送，普通 Pull Request 已创建：\n${pullRequestUrl}`);
  console.log(`\n后续步骤：
1. 合并上述 PR，然后运行 Version and Release。
2. 检查并合并 Release Please 创建的 Release PR。
3. 再次运行 Version and Release，创建 Release 并触发构建。`);
} catch (error) {
  fail(`执行失败，请检查当前分支、git status 和远程分支后处理。\n${error.message}`);
}
