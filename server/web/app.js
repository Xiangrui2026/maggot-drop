"use strict";

const id = (name) => document.getElementById(name);
const webRequest = { "X-MaggotDrop-Request": "1" };
const loginPanel = id("login-panel");
const workspace = id("workspace");
const uploadForm = id("upload-form");
const deviceForm = id("device-form");
const target = id("target");
const logout = id("logout");
const refresh = id("refresh");
const more = id("more");
const list = id("files");
const progress = id("progress");
const dates = new Intl.DateTimeFormat("zh-CN", { dateStyle: "medium", timeStyle: "short" });
let before = null;
let uploading = false;
let loadingFiles = false;
let refreshPending = false;
let webDevice = null;
let devices = new Map();
let socket = null;
let reconnectTimer;

function showLogin(message = "") {
  workspace.hidden = true;
  logout.hidden = true;
  loginPanel.hidden = false;
  id("initial-status").hidden = true;
  id("login-status").textContent = message;
  id("upload-status").textContent = "";
  id("device-status").textContent = "";
  id("devices").replaceChildren();
  list.replaceChildren();
  hideToken();
  webDevice = null;
  devices.clear();
  clearTimeout(reconnectTimer);
  if (socket) {
    socket.onclose = null;
    socket.close();
    socket = null;
  }
}

function showWorkspace() {
  workspace.hidden = false;
  logout.hidden = false;
  loginPanel.hidden = true;
  id("initial-status").hidden = true;
}

async function initialize() {
  try {
    const response = await fetch("/api/session");
    if (response.status === 401) {
      const loginFailed = new URLSearchParams(location.search).get("login") === "failed";
      showLogin(loginFailed ? "IAM 登录未完成，请重试。" : "");
      return;
    }
    if (!response.ok) throw new Error();
    webDevice = await response.json();
    showWorkspace();
    await loadDevices();
    loadFiles();
    connectEvents();
  } catch {
    showLogin("无法读取会话，请重试。");
  }
}

function connectEvents() {
  if (!webDevice) return;
  const endpoint = new URL("/api/events", location.href);
  endpoint.protocol = location.protocol === "https:" ? "wss:" : "ws:";
  socket = new WebSocket(endpoint);
  socket.onmessage = (event) => {
    const message = JSON.parse(event.data);
    if (message.type === "ready" || message.type === "file_uploaded") loadFiles();
  };
  socket.onclose = () => {
    socket = null;
    if (!webDevice) return;
    reconnectTimer = setTimeout(async () => {
      try {
        const response = await fetch("/api/session");
        if (response.status === 401) {
          showLogin("会话已结束，请重新登录。");
          return;
        }
      } catch {
        // The next connection attempt also handles temporary network failures.
      }
      connectEvents();
    }, 4000);
  };
}

logout.addEventListener("click", async () => {
  try {
    const response = await fetch("/api/session", { method: "DELETE", headers: webRequest });
    if (!response.ok) throw new Error();
    showLogin();
  } catch {
    id("list-status").textContent = "退出失败，请重试。";
  }
});

async function loadDevices() {
  try {
    const response = await fetch("/api/devices");
    if (response.status === 401) {
      showLogin("会话已结束，请重新登录。");
      return;
    }
    if (!response.ok) throw new Error();
    const result = await response.json();
    if (!webDevice) return;
    const selected = target.value;
    devices = new Map(result.devices.map((device) => [device.id, device]));
    target.replaceChildren(new Option("请选择接收设备", ""));
    const rows = [];
    for (const device of devices.values()) {
      const row = document.createElement("li");
      const name = document.createElement("span");
      const details = document.createElement("small");
      name.textContent = device.name;
      details.textContent = device.id;
      row.append(name, details);
      rows.push(row);
      if (!device.is_web) target.add(new Option(device.name, device.id));
    }
    id("devices").replaceChildren(...rows);
    if (devices.has(selected)) target.value = selected;
    id("device-status").textContent = devices.size === 1 ? "添加其他设备后即可从 Web 发送文件。" : "";
  } catch {
    id("device-status").textContent = "读取设备失败，请刷新页面。";
  }
}

function hideToken() {
  id("access-token").value = "";
  id("token-panel").hidden = true;
}

deviceForm.addEventListener("submit", async (event) => {
  event.preventDefault();
  const submit = deviceForm.querySelector("button");
  const status = id("device-status");
  submit.disabled = true;
  try {
    const response = await fetch("/api/devices", {
      method: "POST",
      headers: { ...webRequest, "Content-Type": "application/json" },
      body: JSON.stringify({ name: id("device-name").value })
    });
    if (response.status === 401) {
      showLogin("会话已结束，请重新登录。");
      return;
    }
    if (response.status === 400) {
      status.textContent = "请输入有效的设备名称，Web 为系统设备名。";
      return;
    }
    if (!response.ok) throw new Error();
    const result = await response.json();
    if (!webDevice) return;
    deviceForm.reset();
    id("access-token").value = result.access_token;
    id("token-panel").hidden = false;
    await loadDevices();
  } catch {
    status.textContent = "添加设备失败，请重试。";
  } finally {
    submit.disabled = false;
  }
});

id("hide-token").addEventListener("click", hideToken);
id("copy-token").addEventListener("click", async () => {
  const field = id("access-token");
  try {
    await navigator.clipboard.writeText(field.value);
    id("device-status").textContent = "已复制 Access Token。";
  } catch {
    field.select();
    id("device-status").textContent = "请手动复制选中的 Access Token。";
  }
});

function fileSize(bytes) {
  if (bytes < 1024) return bytes + " B";
  let size = bytes;
  for (const unit of ["KiB", "MiB", "GiB", "TiB", "PiB"]) {
    size /= 1024;
    if (size < 1024 || unit === "PiB") return size.toFixed(1) + " " + unit;
  }
}

function fileRow(file) {
  const row = document.createElement("li");
  const name = document.createElement("span");
  const details = document.createElement("small");
  name.textContent = file.name;
  const received = file.target_device_id === webDevice.id;
  const peer = devices.get(received ? file.sender_device_id : file.target_device_id);
  const direction = received ? "来自 " : "发送至 ";
  details.textContent = [direction + (peer?.name ?? "其他设备"), fileSize(file.size),
    dates.format(new Date(file.uploaded_at))].join(" · ");
  row.append(name, details);
  if (received) {
    const link = document.createElement("a");
    link.href = file.download_url;
    link.download = file.name;
    link.textContent = "下载";
    link.setAttribute("aria-label", "下载 " + file.name);
    row.append(link);
  }
  return row;
}

async function loadFiles(append = false) {
  if (!webDevice) return;
  if (loadingFiles) {
    if (!append) refreshPending = true;
    return;
  }
  loadingFiles = true;
  refresh.disabled = true;
  more.disabled = true;
  logout.disabled = true;
  try {
    const path = append ? "/api/files?before=" + encodeURIComponent(before) : "/api/files";
    const response = await fetch(path);
    if (response.status === 401) {
      showLogin("会话已结束，请重新登录。");
      return;
    }
    if (!response.ok) throw new Error();
    const page = await response.json();
    if (!webDevice) return;
    if (!append) list.replaceChildren();
    list.append(...page.files.map(fileRow));
    before = page.next_before;
    more.hidden = before === null;
    id("list-status").textContent = list.childElementCount ? "" : "还没有收发记录。";
  } catch {
    if (workspace.hidden) showLogin("无法读取文件列表，请重试。");
    else id("list-status").textContent = "读取文件列表失败，请重试。";
  } finally {
    loadingFiles = false;
    refresh.disabled = false;
    more.disabled = false;
    logout.disabled = uploading;
    if (refreshPending) {
      refreshPending = false;
      loadFiles();
    }
  }
}

refresh.addEventListener("click", () => loadFiles());
more.addEventListener("click", () => loadFiles(true));
uploadForm.addEventListener("submit", (event) => {
  event.preventDefault();
  const data = new FormData(uploadForm);
  const submit = uploadForm.querySelector("button");
  const fileInput = id("file");
  const status = id("upload-status");
  uploading = true;
  submit.disabled = true;
  fileInput.disabled = true;
  target.disabled = true;
  logout.disabled = true;
  progress.hidden = false;
  progress.removeAttribute("value");
  status.textContent = "正在上传…";

  const request = new XMLHttpRequest();
  request.open("POST", "/api/files");
  request.setRequestHeader("X-MaggotDrop-Request", "1");
  request.upload.addEventListener("progress", (event) => {
    if (event.lengthComputable) progress.value = event.loaded / event.total * 100;
  });
  request.addEventListener("loadend", () => {
    uploading = false;
    submit.disabled = false;
    fileInput.disabled = false;
    target.disabled = false;
    logout.disabled = loadingFiles;
    progress.hidden = true;
    if (request.status === 201) {
      fileInput.value = "";
      status.textContent = "已发送。";
      loadFiles();
    } else if (request.status === 401) {
      showLogin("会话已结束，请重新登录。");
    } else if (request.status === 413) {
      status.textContent = "文件超过服务器的上传大小限制。";
    } else {
      status.textContent = "上传失败，请重试。";
    }
  });
  request.send(data);
});

initialize();
