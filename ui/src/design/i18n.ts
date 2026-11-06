import React, { createContext, useContext, useState } from "react";

export type SupportedLocale = "en" | "ru" | "uz" | "es";

export interface Translations {
  nav: {
    devices: string;
    broadcast: string;
    settings: string;
    scanLan: string;
    scanning: string;
    addDevice: string;
    collapse: string;
  };
  devices: {
    title: string;
    subtitle: string;
    searchPlaceholder: string;
    filterAll: string;
    filterMac: string;
    filterSaved: string;
    filterWindows: string;
    connect: string;
    connecting: string;
    connected: string;
    idle: string;
    offline: string;
    directConnect: string;
    directConnectPrompt: string;
    addManualTitle: string;
    addManualSubtitle: string;
    noDevicesFound: string;
    noDevicesHint: string;
    getStartedTitle: string;
    getStartedHost: string;
    getStartedViewer: string;
    getStartedManual: string;
    rescan: string;
    latency: string;
    removeDevice: string;
    confirmRemove: string;
  };
  host: {
    title: string;
    subtitle: string;
    startHost: string;
    stopHost: string;
    statusActive: string;
    statusStopped: string;
    port: string;
    fps: string;
    bitrate: string;
    viewersCount: string;
    captureDisplay: string;
    networkIps: string;
    copyInviteLink: string;
    inviteCopied: string;
    streamConfig: string;
    selectMonitor: string;
    primaryBadge: string;
    optimizationPreset: string;
    deskMode: string;
    deskModeDesc: string;
    gameMode: string;
    gameModeDesc: string;
    askApproval: string;
    viewOnly: string;
    updating: string;
  };
  settings: {
    title: string;
    subtitle: string;
    general: string;
    streaming: string;
    platform: string;
    language: string;
    languageDesc: string;
    antiMirrorTitle: string;
    antiMirrorDesc: string;
    antiMirrorEnabled: string;
    antiMirrorDisabled: string;
    audioCodec: string;
    videoQuality: string;
    hotkeys: string;
    hotkeyCycle: string;
    hotkeySingle: string;
    hotkeyDual: string;
    hotkeyQuad: string;
    hotkeyCommand: string;
    save: string;
    reset: string;
  };
  modal: {
    connectTitle: string;
    connectToPeer: string;
    connectDesc: string;
    deviceLabel: string;
    deviceLabelPlaceholder: string;
    hostnameOrIp: string;
    hostnamePlaceholder: string;
    port: string;
    pairingCode: string;
    passwordPlaceholder: string;
    connectingProgress: string;
    connectButton: string;
    pairDevice: string;
    pairCompareTitle: string;
    pairCompareDesc: string;
    pairCompareMatch: string;
    pairCompareMismatch: string;
  };
  hud: {
    missionControl: string;
    appExpose: string;
    spotlight: string;
    taskView: string;
    desktop: string;
    lock: string;
    securityScreen: string;
    snapshot: string;
    exitFullscreen: string;
    toggleFullscreen: string;
    stats: string;
    record: string;
    recording: string;
    audio: string;
    muted: string;
    scaling: string;
    swap: string;
    pip: string;
    remotePresenter: string;
    switchMonitor: string;
    activeController: string;
    gameMode: string;
    deskMode: string;
    pause: string;
    resume: string;
  };
  fileDrop: {
    transferring: string;
    complete: string;
    dropToTransfer: string;
    highSpeedHint: string;
    filePayload: string;
  };
  telemetry: {
    title: string;
    closeTitle: string;
    transport: string;
    videoCodec: string;
    resolution: string;
    rendererShader: string;
    streamRate: string;
    presentRate: string;
    networkRtt: string;
    clientDecode: string;
    networkWire: string;
    pixelThroughput: string;
    packetLoss: string;
    qualityPreset: string;
    videoFrames: string;
    refinementTiles: string;
    multicastActive: string;
    webGpuLabel: string;
    canvas2dLabel: string;
  };
  commands: {
    title: string;
    searchPlaceholder: string;
    escToClose: string;
    noCommandsFound: string;
    peersCategory: string;
    gesturesCategory: string;
    layoutCategory: string;
    actionsCategory: string;
    switchTo: string;
    activeBadge: string;
    layoutSingle: string;
    layoutSplit: string;
    layoutQuad: string;
    macMissionControl: string;
    macAppExpose: string;
    macSpotlight: string;
    macScreenshot: string;
    winTaskView: string;
    winShowDesktop: string;
    winLock: string;
    winCtrlAltDel: string;
    toggleFullscreen: string;
    toggleHostMode: string;
    addRemoteDevice: string;
    captureSnapshot: string;
    disconnectActive: string;
    pauseStream: string;
    resumeStream: string;
  };
  session: {
    sidebarToggle: string;
    commandsButton: string;
    ctrlPassthrough: string;
    ctrlCmdSwap: string;
    edgePortalOn: string;
    edgePortalOff: string;
    swapToPrimary: string;
    pairingModalTitle: string;
    pairingModalDesc: string;
    pairingModalPlaceholder: string;
    reconnectingAttempt: string;
    disconnectedReason: string;
    disconnectedNotice: string;
    closeStream: string;
    failedToStream: string;
    tryAgain: string;
    retry: string;
    dismissError: string;
    muteHost: string;
    playHostAudio: string;
    pauseHost: string;
    resumeHost: string;
    streamPaused: string;
    moveHere: string;
    takeBack: string;
    takenOverNotice: string;
  };
  common: {
    cancel: string;
    save: string;
    delete: string;
    close: string;
    copy: string;
    copied: string;
    edit: string;
    name: string;
    address: string;
    port: string;
  };
}

const en: Translations = {
  nav: {
    devices: "Devices",
    broadcast: "Share Screen",
    settings: "Settings",
    scanLan: "Scan LAN",
    scanning: "Scanning…",
    addDevice: "Add Device",
    collapse: "Collapse Sidebar",
  },
  devices: {
    title: "Discovered Devices",
    subtitle: "Screen-sharing hosts and low-latency OynaStream servers on your network.",
    searchPlaceholder: "Search devices, paste IP:port or Tailscale address…",
    filterAll: "All",
    filterMac: "macOS",
    filterWindows: "Windows",
    filterSaved: "Saved",
    connect: "Connect",
    connecting: "Connecting…",
    connected: "Live",
    idle: "Available",
    offline: "Offline",
    directConnect: "Direct Connect",
    directConnectPrompt: "Quick connect to IP, Tailscale, or invite link",
    addManualTitle: "Add Device Manually",
    addManualSubtitle: "Connect directly to any IP address or hostname",
    noDevicesFound: "No devices found on this network",
    noDevicesHint:
      "Install Oyna on the computer you want to control and start hosting. It will appear here on its own.",
    getStartedTitle: "Get started in three steps",
    getStartedHost:
      "On the computer you want to control: open Oyna, go to Host, and press Start hosting.",
    getStartedViewer:
      "On this device: wait a few seconds. The host shows up in the list. Click it to connect.",
    getStartedManual:
      "Not showing up? Use the search box above to type its IP address, or an oyna:// link.",
    rescan: "Scan Network",
    latency: "Latency",
    removeDevice: "Remove",
    confirmRemove: "Are you sure you want to remove this device?",
  },
  host: {
    title: "Screen Sharing & Broadcast",
    subtitle:
      "Broadcast your display with ultra-low latency hardware encoding. Macs, Windows PCs, and mobile devices on your Wi-Fi can view and optionally control this machine.",
    startHost: "Start Sharing Screen",
    stopHost: "Stop Sharing Screen",
    statusActive: "Screen Sharing Active",
    statusStopped: "Screen Sharing Idle",
    port: "Port",
    fps: "Target FPS",
    bitrate: "Bitrate (kbps)",
    viewersCount: "Active Viewers",
    captureDisplay: "Display to Share",
    networkIps: "Network IP Addresses",
    copyInviteLink: "📋 Copy Invite Link",
    inviteCopied: "✓ Invite Copied",
    streamConfig: "Stream Configuration",
    selectMonitor: "Select Monitor",
    primaryBadge: "Primary",
    optimizationPreset: "Optimization Preset",
    deskMode: "Desk Mode",
    deskModeDesc: "60fps · Razor-sharp text for coding and reading",
    gameMode: "Game Mode",
    gameModeDesc: "120fps · Ultra-low latency for games & high refresh",
    askApproval: "Ask for approval before each viewer connects",
    viewOnly: "View-only (guests cannot control mouse, keyboard, or clipboard)",
    updating: "Updating…",
  },
  settings: {
    title: "Preferences",
    subtitle:
      "Configure application preferences, network streaming behavior, and platform appearance.",
    general: "General",
    streaming: "Streaming & Codecs",
    platform: "Platform Integration",
    language: "Language",
    languageDesc: "Choose your interface language.",
    antiMirrorTitle: "Anti-Mirror Screen Protection",
    antiMirrorDesc:
      "Hides the Oyna window from screen recordings and screenshots to avoid feedback loops.",
    antiMirrorEnabled: "Enabled (Excluded from capture)",
    antiMirrorDisabled: "Disabled (Visible to screenshots)",
    audioCodec: "Audio Codec",
    videoQuality: "Default Quality Mode",
    hotkeys: "Keyboard Shortcuts",
    hotkeyCycle: "Cycle active remote peer session",
    hotkeySingle: "Toggle single-viewport focus view",
    hotkeyDual: "Toggle side-by-side dual layout",
    hotkeyQuad: "Toggle 2×2 multi-monitor quad view",
    hotkeyCommand: "Quick command palette & search",
    save: "Save Changes",
    reset: "Reset Defaults",
  },
  modal: {
    connectTitle: "Connect to Remote Device",
    connectToPeer: "Connect to",
    connectDesc:
      "Connect to a computer running Oyna. Enter its address and, if the host shows one, the pairing code.",
    deviceLabel: "Device Label",
    deviceLabelPlaceholder: "e.g. Studio Workstation, Living Room PC, Mac Mini",
    hostnameOrIp: "Hostname or IP",
    hostnamePlaceholder: "192.168.1.50 or workstation.local",
    port: "Port",
    pairingCode: "Pairing code (kept in memory only)",
    passwordPlaceholder: "Paste the pairing code, or leave blank for No Auth",
    connectingProgress: "Connecting & Handshaking…",
    connectButton: "Connect",
    pairDevice: "Pair this device",
    pairCompareTitle: "Compare the codes",
    pairCompareDesc:
      'Check that this code and emblem match the ones on the host. The host must press "Pair this device" too.',
    pairCompareMatch: "They match",
    pairCompareMismatch: "They do not match",
  },
  hud: {
    missionControl: "Mission Control",
    appExpose: "App Exposé",
    spotlight: "Spotlight",
    taskView: "Task View",
    desktop: "Desktop",
    lock: "Lock",
    securityScreen: "Ctrl+Alt+Del",
    snapshot: "Snapshot",
    exitFullscreen: "Exit",
    toggleFullscreen: "Fullscreen (F11)",
    stats: "Stats",
    record: "Record",
    recording: "REC",
    audio: "Audio",
    muted: "Muted",
    scaling: "Scaling",
    swap: "Swap",
    pip: "PiP",
    remotePresenter: "Remote Presenter",
    switchMonitor: "Switch Remote Monitor",
    activeController: "Controller",
    gameMode: "Game Mode",
    deskMode: "Desk Mode",
    pause: "Pause",
    resume: "Resume",
  },
  fileDrop: {
    transferring: "Transferring to Remote Desktop",
    complete: "Complete",
    dropToTransfer: "Drop files to transfer to Remote Desktop",
    highSpeedHint: "Direct high-speed transfer into remote Downloads folder via OynaStream",
    filePayload: "File payload",
  },
  telemetry: {
    title: "Studio Telemetry & Pacing",
    closeTitle: "Close Overlay (Ctrl+Shift+I)",
    transport: "Transport",
    videoCodec: "Video Codec",
    resolution: "Resolution",
    rendererShader: "Renderer & Shader",
    streamRate: "Stream Rate",
    presentRate: "Present Rate",
    networkRtt: "Network RTT",
    clientDecode: "Client Decode",
    networkWire: "Network (Wire)",
    pixelThroughput: "Pixel Throughput",
    packetLoss: "Packet Loss",
    qualityPreset: "Quality Preset",
    videoFrames: "Video Frames",
    refinementTiles: "4:4:4 Refinement Tiles",
    multicastActive: "📡 Multicast LAN Broadcast Active",
    webGpuLabel: "WebGPU",
    canvas2dLabel: "Canvas2D Fallback",
  },
  commands: {
    title: "Quick Command Palette",
    searchPlaceholder: "Type a command, gesture, or machine name…",
    escToClose: "ESC to close",
    noCommandsFound: "No matching commands found.",
    peersCategory: "Peers",
    gesturesCategory: "Gestures",
    layoutCategory: "Layout",
    actionsCategory: "Actions",
    switchTo: "Switch to",
    activeBadge: "Active",
    layoutSingle: "Layout: Single Focus Mode (1×1)",
    layoutSplit: "Layout: Side-by-Side Split View (1×2)",
    layoutQuad: "Layout: Quad Matrix Wall (2×2)",
    macMissionControl: "macOS: Mission Control (⌃↑)",
    macAppExpose: "macOS: App Exposé (⌃↓)",
    macSpotlight: "macOS: Spotlight Search (⌘Space)",
    macScreenshot: "macOS: Interactive Screenshot (⌘⇧4)",
    winTaskView: "Windows/Linux: Task View",
    winShowDesktop: "Windows/Linux: Show Desktop",
    winLock: "Windows/Linux: Lock Workstation",
    winCtrlAltDel: "Windows/Linux: Security Screen",
    toggleFullscreen: "Toggle Immersive Fullscreen Mode",
    toggleHostMode: "Toggle Share This PC (Hosting Mode)",
    addRemoteDevice: "Add Remote Device by IP / Hostname",
    captureSnapshot: "Capture Lossless PNG Snapshot (📷)",
    disconnectActive: "Disconnect Active Device",
    pauseStream: "Pause Video Stream (⏸)",
    resumeStream: "Resume Video Stream (▶)",
  },
  session: {
    sidebarToggle: "Toggle Sidebar (Ctrl+B)",
    commandsButton: "Commands",
    ctrlPassthrough: "Ctrl Passthrough",
    ctrlCmdSwap: "Ctrl ⌘ Swap",
    edgePortalOn: "Edge Portal: ON",
    edgePortalOff: "Edge Portal: OFF",
    swapToPrimary: "Swap to Primary (Ctrl+2)",
    pairingModalTitle: "Connect to",
    pairingModalDesc: "Paste the pairing code shown on the remote device.",
    pairingModalPlaceholder: "Pairing code",
    reconnectingAttempt: "Reconnecting (attempt",
    disconnectedReason: "Disconnected:",
    disconnectedNotice: "Disconnected — Click Connect to start remote session",
    closeStream: "Close stream",
    failedToStream: "Failed to stream:",
    tryAgain: "Try again",
    retry: "Retry",
    dismissError: "Dismiss error",
    muteHost: "Mute this host",
    playHostAudio: "Play this host’s sound (Opus)",
    pauseHost: "Pause video stream",
    resumeHost: "Resume video stream",
    streamPaused: "Stream Paused",
    moveHere: "Move Here",
    takeBack: "Take Back",
    takenOverNotice: "This session was taken over by another device.",
  },
  common: {
    cancel: "Cancel",
    save: "Save",
    delete: "Delete",
    close: "Close",
    copy: "Copy",
    copied: "Copied!",
    edit: "Edit",
    name: "Name",
    address: "Address / Host",
    port: "Port",
  },
};

const ru: Translations = {
  nav: {
    devices: "Устройства",
    broadcast: "Трансляция",
    settings: "Настройки",
    scanLan: "Сканировать сеть",
    scanning: "Сканирование…",
    addDevice: "Добавить",
    collapse: "Свернуть панель",
  },
  devices: {
    title: "Найденные устройства",
    subtitle: "Серверы удаленного доступа и OynaStream в вашей локальной сети.",
    searchPlaceholder: "Поиск устройств, IP:порт или адрес Tailscale…",
    filterAll: "Все",
    filterMac: "macOS",
    filterWindows: "Windows",
    filterSaved: "Сохраненные",
    connect: "Подключиться",
    connecting: "Подключение…",
    connected: "В сети",
    idle: "Доступен",
    offline: "Не в сети",
    directConnect: "Прямое подключение",
    directConnectPrompt: "Быстрое подключение по IP или ссылке-приглашению",
    addManualTitle: "Добавить вручную",
    addManualSubtitle: "Подключение напрямую к любому IP-адресу или имени хоста",
    noDevicesFound: "Устройства в сети не найдены",
    noDevicesHint:
      "Установите Oyna на компьютер, которым хотите управлять, и запустите хостинг. Он появится здесь сам.",
    getStartedTitle: "Начните за три шага",
    getStartedHost:
      "На управляемом компьютере откройте Oyna, перейдите в «Хост» и нажмите «Запустить».",
    getStartedViewer:
      "На этом устройстве подождите несколько секунд. Хост появится в списке. Нажмите на него.",
    getStartedManual: "Не появился? Введите его IP-адрес или ссылку oyna:// в поле поиска выше.",
    rescan: "Сканировать сеть",
    latency: "Задержка",
    removeDevice: "Удалить",
    confirmRemove: "Вы уверены, что хотите удалить это устройство?",
  },
  host: {
    title: "Трансляция и общий доступ",
    subtitle:
      "Транслируйте экран с аппаратным кодированием сверхнизкой задержки. Mac, Windows ПК и мобильные устройства в вашей сети Wi-Fi могут просматривать экран и управлять им.",
    startHost: "Начать трансляцию экрана",
    stopHost: "Остановить трансляцию",
    statusActive: "Трансляция экрана активна",
    statusStopped: "Трансляция неактивна",
    port: "Порт",
    fps: "Частота кадров (FPS)",
    bitrate: "Битрейт (кбит/с)",
    viewersCount: "Активные зрители",
    captureDisplay: "Экран для трансляции",
    networkIps: "Сетевые IP-адреса",
    copyInviteLink: "📋 Копировать приглашение",
    inviteCopied: "✓ Ссылка скопирована",
    streamConfig: "Параметры трансляции",
    selectMonitor: "Выберите монитор",
    primaryBadge: "Основной",
    optimizationPreset: "Режим оптимизации",
    deskMode: "Рабочий режим",
    deskModeDesc: "60 кадр/с · Максимальная четкость текста для работы и кода",
    gameMode: "Игровой режим",
    gameModeDesc: "120 кадр/с · Минимальная задержка для игр и плавности",
    askApproval: "Запрашивать разрешение перед каждым подключением",
    viewOnly: "Только просмотр (без управления мышью и клавиатурой)",
    updating: "Обновление…",
  },
  settings: {
    title: "Настройки",
    subtitle: "Настройка параметров приложения, параметров сети и системной интеграции.",
    general: "Основные",
    streaming: "Трансляция и кодеки",
    platform: "Системная интеграция",
    language: "Язык интерфейса",
    languageDesc: "Выберите язык интерфейса.",
    antiMirrorTitle: "Защита от рекурсивного захвата экрана",
    antiMirrorDesc:
      "Скрывает окно Oyna при записи и создании скриншотов во избежание зеркального эффекта.",
    antiMirrorEnabled: "Включено (скрыто на скриншотах)",
    antiMirrorDisabled: "Выключено (отображается на скриншотах)",
    audioCodec: "Аудиокодек",
    videoQuality: "Режим качества по умолчанию",
    hotkeys: "Горячие клавиши",
    hotkeyCycle: "Переключение активного сеанса",
    hotkeySingle: "Один экран на весь размер",
    hotkeyDual: "Разделенный вид двух экранов",
    hotkeyQuad: "Сетка из 4 экранов (2×2)",
    hotkeyCommand: "Командная строка и быстрый поиск",
    save: "Сохранить изменения",
    reset: "Сбросить",
  },
  modal: {
    connectTitle: "Подключение к удаленному устройству",
    connectToPeer: "Подключение к",
    connectDesc:
      "Подключитесь к компьютеру с Oyna. Введите его адрес и, если хост показывает код сопряжения, введите и его.",
    deviceLabel: "Имя устройства",
    deviceLabelPlaceholder: "например, Рабочая станция, ПК в гостиной, Mac Mini",
    hostnameOrIp: "Имя хоста или IP",
    hostnamePlaceholder: "192.168.1.50 или workstation.local",
    port: "Порт",
    pairingCode: "Код сопряжения (хранится только в памяти)",
    passwordPlaceholder: "Вставьте код сопряжения или оставьте пустым",
    connectingProgress: "Подключение и согласование…",
    connectButton: "Подключиться",
    pairDevice: "Сопрячь это устройство",
    pairCompareTitle: "Сравните коды",
    pairCompareDesc:
      "Убедитесь, что код и эмблема совпадают с показанными на хосте. На хосте тоже нужно нажать «Сопрячь это устройство».",
    pairCompareMatch: "Совпадают",
    pairCompareMismatch: "Не совпадают",
  },
  hud: {
    missionControl: "Mission Control",
    appExpose: "App Exposé",
    spotlight: "Spotlight",
    taskView: "Обзор задач",
    desktop: "Рабочий стол",
    lock: "Блокировка",
    securityScreen: "Ctrl+Alt+Del",
    snapshot: "Снимок экрана",
    exitFullscreen: "Выход",
    toggleFullscreen: "Во весь экран (F11)",
    stats: "Статистика",
    record: "Запись",
    recording: "ЗАПИСЬ",
    audio: "Звук",
    muted: "Без звука",
    scaling: "Масштабирование",
    swap: "Сменить",
    pip: "Картинка в картинке",
    remotePresenter: "Удаленный курсор",
    switchMonitor: "Сменить удаленный монитор",
    activeController: "Геймпад",
    gameMode: "Игровой режим",
    deskMode: "Рабочий режим",
    pause: "Пауза",
    resume: "Возобновить",
  },
  fileDrop: {
    transferring: "Передача на удаленный рабочий стол",
    complete: "Завершено",
    dropToTransfer: "Перетащите файлы для отправки на удаленный ПК",
    highSpeedHint: "Прямая передача на высокой скорости в папку «Загрузки» через OynaStream",
    filePayload: "Файловый пакет",
  },
  telemetry: {
    title: "Телеметрия студии и синхронизация",
    closeTitle: "Закрыть панель (Ctrl+Shift+I)",
    transport: "Транспорт",
    videoCodec: "Видеокодек",
    resolution: "Разрешение",
    rendererShader: "Рендерер и шейдеры",
    streamRate: "Частота потока",
    presentRate: "Частота вывода",
    networkRtt: "Сетевой пинг (RTT)",
    clientDecode: "Декодирование",
    networkWire: "Канал сети",
    pixelThroughput: "Пропускная способность",
    packetLoss: "Потеря пакетов",
    qualityPreset: "Профиль качества",
    videoFrames: "Кадров видео",
    refinementTiles: "Плитки четкости 4:4:4",
    multicastActive: "📡 Трансляция Multicast LAN активна",
    webGpuLabel: "WebGPU",
    canvas2dLabel: "Canvas2D (резервный)",
  },
  commands: {
    title: "Быстрая командная строка",
    searchPlaceholder: "Введите команду, жест или имя устройства…",
    escToClose: "ESC для выхода",
    noCommandsFound: "Команды не найдены.",
    peersCategory: "Устройства",
    gesturesCategory: "Жесты",
    layoutCategory: "Разметка",
    actionsCategory: "Действия",
    switchTo: "Переключиться на",
    activeBadge: "Активно",
    layoutSingle: "Один экран (1×1)",
    layoutSplit: "Разделенный вид (1×2)",
    layoutQuad: "Сетка 4 экрана (2×2)",
    macMissionControl: "macOS: Mission Control (⌃↑)",
    macAppExpose: "macOS: App Exposé (⌃↓)",
    macSpotlight: "macOS: Spotlight Поиск (⌘Space)",
    macScreenshot: "macOS: Снимок области (⌘⇧4)",
    winTaskView: "Windows/Linux: Представление задач",
    winShowDesktop: "Windows/Linux: Показать рабочий стол",
    winLock: "Windows/Linux: Заблокировать компьютер",
    winCtrlAltDel: "Windows/Linux: Экран безопасности",
    toggleFullscreen: "Переключить полноэкранный режим",
    toggleHostMode: "Включить трансляцию этого ПК",
    addRemoteDevice: "Добавить устройство по IP / имени",
    captureSnapshot: "Сделать снимок экрана PNG (📷)",
    disconnectActive: "Отключить активное устройство",
    pauseStream: "Приостановить видеопоток (⏸)",
    resumeStream: "Возобновить видеопоток (▶)",
  },
  session: {
    sidebarToggle: "Боковая панель (Ctrl+B)",
    commandsButton: "Команды",
    ctrlPassthrough: "Проброс Ctrl",
    ctrlCmdSwap: "Замена Ctrl ⌘",
    edgePortalOn: "Портал курсора: ВКЛ",
    edgePortalOff: "Портал курсора: ВЫКЛ",
    swapToPrimary: "Сделать главным (Ctrl+2)",
    pairingModalTitle: "Подключение к",
    pairingModalDesc: "Вставьте код сопряжения, показанный на удалённом устройстве.",
    pairingModalPlaceholder: "Код сопряжения",
    reconnectingAttempt: "Переподключение (попытка",
    disconnectedReason: "Отключено:",
    disconnectedNotice: "Отключено — нажмите Подключиться для начала сеанса",
    closeStream: "Закрыть поток",
    failedToStream: "Ошибка трансляции:",
    tryAgain: "Повторить",
    retry: "Повторить",
    dismissError: "Закрыть уведомление",
    muteHost: "Заглушить звук",
    playHostAudio: "Включить звук хоста (Opus)",
    pauseHost: "Приостановить видео",
    resumeHost: "Возобновить видео",
    streamPaused: "Поток приостановлен",
    moveHere: "Перенести сюда",
    takeBack: "Вернуть",
    takenOverNotice: "Сеанс был перехвачен другим устройством.",
  },
  common: {
    cancel: "Отмена",
    save: "Сохранить",
    delete: "Удалить",
    close: "Закрыть",
    copy: "Копировать",
    copied: "Скопировано!",
    edit: "Редактировать",
    name: "Название",
    address: "Адрес / Хост",
    port: "Порт",
  },
};

const uz: Translations = {
  nav: {
    devices: "Qurilmalar",
    broadcast: "Ekranni uzatish",
    settings: "Sozlamalar",
    scanLan: "Tarmoqni skanerlash",
    scanning: "Qidirilmoqda…",
    addDevice: "Qurilma qo‘shish",
    collapse: "Panelni yig‘ish",
  },
  devices: {
    title: "Aniqlangan qurilmalar",
    subtitle: "Tarmoqdagi ekran ulashish xostlari va past kechikishli OynaStream serverlari.",
    searchPlaceholder: "Qurilmalarni qidirish, IP:port yoki Tailscale manzilini kiriting…",
    filterAll: "Barchasi",
    filterMac: "macOS",
    filterWindows: "Windows",
    filterSaved: "Saqlanganlar",
    connect: "Ulanish",
    connecting: "Ulanmoqda…",
    connected: "Jonli",
    idle: "Mavjud",
    offline: "Oflayn",
    directConnect: "To‘g‘ridan-to‘g‘ri ulanish",
    directConnectPrompt: "IP, Tailscale yoki taklif havolasi orqali tezkor ulanish",
    addManualTitle: "Qurilmani qo‘lda qo‘shish",
    addManualSubtitle: "Istalgan IP-manzil yoki xost nomiga to‘g‘ridan-to‘g‘ri ulanish",
    noDevicesFound: "Bu tarmoqda qurilma topilmadi",
    noDevicesHint:
      "Boshqarmoqchi bo‘lgan kompyuteringizga Oyna o‘rnating va hostingni yoqing. U bu yerda o‘zi paydo bo‘ladi.",
    getStartedTitle: "Uch qadamda boshlang",
    getStartedHost:
      "Boshqariladigan kompyuterda Oyna’ni oching, Host bo‘limiga o‘ting va Start hosting tugmasini bosing.",
    getStartedViewer:
      "Bu qurilmada bir necha soniya kuting. Host ro‘yxatda paydo bo‘ladi. Unga bosing.",
    getStartedManual:
      "Ko‘rinmayaptimi? Yuqoridagi qidiruv maydoniga IP manzil yoki oyna:// havolasini kiriting.",
    rescan: "Tarmoqni yangilash",
    latency: "Kechikish",
    removeDevice: "O‘chirish",
    confirmRemove: "Haqiqatan ham bu qurilmani o‘chirmoqchimisiz?",
  },
  host: {
    title: "Ekranni ulashish va translyatsiya",
    subtitle:
      "Apparatli kodlash va minimal kechikish bilan ekranni uzating. Wi-Fi tarmog‘idagi Mac, Windows va mobil qurilmalar ekranni ko‘rishi va boshqarishi mumkin.",
    startHost: "Translyatsiyani boshlash",
    stopHost: "Translyatsiyani to‘xtatish",
    statusActive: "Translyatsiya qilinmoqda",
    statusStopped: "Faol emas",
    port: "Port",
    fps: "Kadr tezligi (FPS)",
    bitrate: "Bitrate (kbps)",
    viewersCount: "Faol tomoshabinlar",
    captureDisplay: "Ulashiladigan ekran",
    networkIps: "Tarmoq IP-manzillari",
    copyInviteLink: "📋 Taklif havolasidan nusxa olish",
    inviteCopied: "✓ Havola nusxalandi",
    streamConfig: "Translyatsiya parametrlari",
    selectMonitor: "Monitorni tanlang",
    primaryBadge: "Asosiy",
    optimizationPreset: "Moslashtirish rejimi",
    deskMode: "Ish rejimi (Desk)",
    deskModeDesc: "60 k/s · Dasturlash va matn uchun o‘ta aniq sifat",
    gameMode: "O‘yin rejimi (Game)",
    gameModeDesc: "120 k/s · O‘yinlar va tezkor kadrlar uchun minimal kechikish",
    askApproval: "Har bir tomoshabin ulanishidan oldin tasdiqlashni so‘rash",
    viewOnly: "Faqat ko‘rish (mehmonlar klaviatura va sichqonchani boshqara olmaydi)",
    updating: "Yangilanmoqda…",
  },
  settings: {
    title: "Sozlamalar",
    subtitle: "Ilova sozlamalari, tarmoq oqimi xususiyatlari va tizim ko‘rinishini sozlang.",
    general: "Umumiy",
    streaming: "Translyatsiya va kodeklar",
    platform: "Tizim integratsiyasi",
    language: "Til",
    languageDesc: "Interfeys tilini tanlang.",
    antiMirrorTitle: "Aks ettirishdan himoya",
    antiMirrorDesc:
      "Cheksiz aks ettirishning oldini olish uchun yozuv va skrinshotlardan dastur oynasini yashiradi.",
    antiMirrorEnabled: "Yoqilgan (skrinshotlarda ko‘rinmaydi)",
    antiMirrorDisabled: "O‘chirilgan (skrinshotlarda ko‘rinadi)",
    audioCodec: "Audio kodek",
    videoQuality: "Standart sifat rejimi",
    hotkeys: "Tezkor tugmalar",
    hotkeyCycle: "Faol masofaviy seansni almashtirish",
    hotkeySingle: "Bitta ekranni to‘liq ko‘rish",
    hotkeyDual: "Yonma-yon ikkita ekran tartibi",
    hotkeyQuad: "4 ta ekranli to‘r ko‘rinishi (2×2)",
    hotkeyCommand: "Tezkor buyruqlar paneli va qidiruv",
    save: "O‘zgarishlarni saqlash",
    reset: "Standart holatga qaytarish",
  },
  modal: {
    connectTitle: "Masofaviy qurilmaga ulanish",
    connectToPeer: "Ulanish:",
    connectDesc:
      "Oyna o‘rnatilgan kompyuterga ulaning. Manzilini va, agar host ko‘rsatsa, juftlash kodini kiriting.",
    deviceLabel: "Qurilma nomi",
    deviceLabelPlaceholder: "masalan, Studiya kompyuteri, Uy kompyuteri, Mac Mini",
    hostnameOrIp: "Xost nomi yoki IP-manzil",
    hostnamePlaceholder: "192.168.1.50 yoki workstation.local",
    port: "Port",
    pairingCode: "Juftlash kodi (faqat xotirada saqlanadi)",
    passwordPlaceholder: "Juftlash kodini qo‘ying yoki bo‘sh qoldiring",
    connectingProgress: "Ulanmoqda va tekshirilmoqda…",
    connectButton: "Ulanish",
    pairDevice: "Bu qurilmani juftlash",
    pairCompareTitle: "Kodlarni solishtiring",
    pairCompareDesc:
      "Kod va emblema hostda ko‘rsatilganiga mos kelishini tekshiring. Hostda ham “Bu qurilmani juftlash” tugmasini bosish kerak.",
    pairCompareMatch: "Ular mos keladi",
    pairCompareMismatch: "Ular mos kelmaydi",
  },
  hud: {
    missionControl: "Mission Control",
    appExpose: "App Exposé",
    spotlight: "Spotlight",
    taskView: "Vazifalar ko‘rinishi",
    desktop: "Ish stoli",
    lock: "Qulflash",
    securityScreen: "Ctrl+Alt+Del",
    snapshot: "Skrinshot",
    exitFullscreen: "Chiqish",
    toggleFullscreen: "To‘liq ekran (F11)",
    stats: "Statistika",
    record: "Yozib olish",
    recording: "YOZIB OLISH",
    audio: "Ovoz",
    muted: "Ovozsiz",
    scaling: "Masshtablash",
    swap: "Almashtirish",
    pip: "Kichik oyna (PiP)",
    remotePresenter: "Masofaviy kursor",
    switchMonitor: "Masofaviy monitorni tanlash",
    activeController: "Geympad",
    gameMode: "O‘yin rejimi",
    deskMode: "Ish rejimi",
    pause: "Pauza",
    resume: "Davom ettirish",
  },
  fileDrop: {
    transferring: "Masofaviy ish stoliga yuborilmoqda",
    complete: "Bajarildi",
    dropToTransfer: "Fayllarni masofaviy kompyuterga tashlang",
    highSpeedHint:
      "OynaStream orqali masofaviy «Yuklab olinganlar» jildiga yuqori tezlikda uzatish",
    filePayload: "Fayl paketi",
  },
  telemetry: {
    title: "Studiya telemetriyasi va sinxronizatsiya",
    closeTitle: "Yopish (Ctrl+Shift+I)",
    transport: "Transport",
    videoCodec: "Videokodek",
    resolution: "O‘lcham",
    rendererShader: "Renderer va shader",
    streamRate: "Oqim tezligi",
    presentRate: "Chiqarish tezligi",
    networkRtt: "Tarmoq kechikishi (RTT)",
    clientDecode: "Dekodlash",
    networkWire: "Tarmoq o‘tkazuvchanligi",
    pixelThroughput: "Piksel uzatish tezligi",
    packetLoss: "Paket yo‘qolishi",
    qualityPreset: "Sifat profili",
    videoFrames: "Video kadrlari",
    refinementTiles: "4:4:4 Aniq piksellar",
    multicastActive: "📡 Multicast LAN orqali uzatish faol",
    webGpuLabel: "WebGPU",
    canvas2dLabel: "Canvas2D (zaxira)",
  },
  commands: {
    title: "Tezkor buyruqlar paneli",
    searchPlaceholder: "Buyruq, harakat yoki qurilma nomini yozing…",
    escToClose: "Chiqish uchun ESC",
    noCommandsFound: "Mos keladigan buyruqlar topilmadi.",
    peersCategory: "Qurilmalar",
    gesturesCategory: "Imo-ishoralar",
    layoutCategory: "Ko‘rinish",
    actionsCategory: "Amallar",
    switchTo: "O‘tish:",
    activeBadge: "Faol",
    layoutSingle: "Bitta ekran (1×1)",
    layoutSplit: "Yonma-yon bo‘lingan (1×2)",
    layoutQuad: "4 ta ekranli to‘r (2×2)",
    macMissionControl: "macOS: Mission Control (⌃↑)",
    macAppExpose: "macOS: App Exposé (⌃↓)",
    macSpotlight: "macOS: Spotlight Qidiruv (⌘Space)",
    macScreenshot: "macOS: Belgilangan hudud skrinshoti (⌘⇧4)",
    winTaskView: "Windows/Linux: Vazifalar ko‘rinishi",
    winShowDesktop: "Windows/Linux: Ish stolini ko‘rsatish",
    winLock: "Windows/Linux: Tizimni qulflash",
    winCtrlAltDel: "Windows/Linux: Xavfsizlik ekrani",
    toggleFullscreen: "To‘liq ekran rejimiga o‘tish",
    toggleHostMode: "Ushbu kompyuterni ulashish (Xost rejimi)",
    addRemoteDevice: "IP yoki xost nomi bo‘yicha qo‘shish",
    captureSnapshot: "Sifatli PNG skrinshot olish (📷)",
    disconnectActive: "Faol qurilmani uzish",
    pauseStream: "Video oqimini to‘xtatib turish (⏸)",
    resumeStream: "Video oqimini davom ettirish (▶)",
  },
  session: {
    sidebarToggle: "Yon panel (Ctrl+B)",
    commandsButton: "Buyruqlar",
    ctrlPassthrough: "Ctrl o‘tishi",
    ctrlCmdSwap: "Ctrl ⌘ almashish",
    edgePortalOn: "Chekka portali: YOQILGAN",
    edgePortalOff: "Chekka portali: O‘CHIRILGAN",
    swapToPrimary: "Asosiy ekranga almashtirish (Ctrl+2)",
    pairingModalTitle: "Ulanish:",
    pairingModalDesc: "Masofaviy qurilmada ko‘rsatilgan juftlash kodini qo‘ying.",
    pairingModalPlaceholder: "Juftlash kodi",
    reconnectingAttempt: "Qayta ulanmoqda (urinish",
    disconnectedReason: "Ulanish uzildi:",
    disconnectedNotice: "Ulanmagan — masofaviy seansni boshlash uchun «Ulanish» tugmasini bosing",
    closeStream: "Oqimni yopish",
    failedToStream: "Oqimda xatolik:",
    tryAgain: "Qayta urinish",
    retry: "Qayta urinish",
    dismissError: "Xabarni yopish",
    muteHost: "Ovozni o‘chirish",
    playHostAudio: "Xost ovozini eshitish (Opus)",
    pauseHost: "Videoni to‘xtatib turish",
    resumeHost: "Videoni davom ettirish",
    streamPaused: "Oqim to‘xtatildi",
    moveHere: "Bu yerga ko‘chirish",
    takeBack: "Qaytarib olish",
    takenOverNotice: "Ushbu seans boshqa qurilma tomonidan egallandi.",
  },
  common: {
    cancel: "Bekor qilish",
    save: "Saqlash",
    delete: "O‘chirish",
    close: "Yopish",
    copy: "Nusxalash",
    copied: "Nusxalandi!",
    edit: "Tahrirlash",
    name: "Nomi",
    address: "Manzil / Xost",
    port: "Port",
  },
};

const es: Translations = {
  nav: {
    devices: "Dispositivos",
    broadcast: "Compartir Pantalla",
    settings: "Ajustes",
    scanLan: "Escanear Red",
    scanning: "Buscando…",
    addDevice: "Añadir Dispositivo",
    collapse: "Contraer Barra Lateral",
  },
  devices: {
    title: "Dispositivos Detectados",
    subtitle: "Servidores y anfitriones de pantalla compartida en su red Wi-Fi.",
    searchPlaceholder: "Buscar o ingresar dirección IP:puerto…",
    filterAll: "Todos",
    filterMac: "macOS",
    filterWindows: "Windows",
    filterSaved: "Guardados",
    connect: "Conectar",
    connecting: "Conectando…",
    connected: "En Vivo",
    idle: "Disponible",
    offline: "Desconectado",
    directConnect: "Conexión Directa",
    directConnectPrompt: "Conectar rápidamente a una IP o enlace",
    addManualTitle: "Añadir Manualmente",
    addManualSubtitle: "Conecte directamente a cualquier dirección IP o nombre de host",
    noDevicesFound: "No se encontraron dispositivos en esta red",
    noDevicesHint:
      "Instale Oyna en el equipo que quiere controlar e inicie el alojamiento. Aparecerá aquí solo.",
    getStartedTitle: "Empiece en tres pasos",
    getStartedHost: "En el equipo a controlar: abra Oyna, vaya a Anfitrión y pulse Iniciar.",
    getStartedViewer:
      "En este dispositivo: espere unos segundos. El anfitrión aparece en la lista. Haga clic en él.",
    getStartedManual:
      "¿No aparece? Escriba su dirección IP o un enlace oyna:// en el buscador de arriba.",
    rescan: "Escanear Red",
    latency: "Latencia",
    removeDevice: "Eliminar",
    confirmRemove: "¿Desea eliminar este dispositivo?",
  },
  host: {
    title: "Emisión y Compartición",
    subtitle:
      "Transmita su pantalla con codificación por hardware de latencia ultrabaja. Equipos Mac, Windows y móviles pueden ver y controlar este equipo.",
    startHost: "Iniciar Compartición de Pantalla",
    stopHost: "Detener Compartición de Pantalla",
    statusActive: "Compartición Activa",
    statusStopped: "Compartición Inactiva",
    port: "Puerto",
    fps: "FPS Objetivo",
    bitrate: "Tasa de bits (kbps)",
    viewersCount: "Espectadores Activos",
    captureDisplay: "Pantalla a Compartir",
    networkIps: "Direcciones IP de Red",
    copyInviteLink: "📋 Copiar Enlace de Invitación",
    inviteCopied: "✓ Enlace Copiado",
    streamConfig: "Configuración de Transmisión",
    selectMonitor: "Seleccionar Monitor",
    primaryBadge: "Principal",
    optimizationPreset: "Perfil de Optimización",
    deskMode: "Modo Escritorio",
    deskModeDesc: "60fps · Texto nítido para programar y leer",
    gameMode: "Modo Juegos",
    gameModeDesc: "120fps · Latencia ultrabaja para juegos y alta fluidez",
    askApproval: "Solicitar confirmación antes de conectar cada visor",
    viewOnly: "Solo visualización (sin control de mouse ni teclado)",
    updating: "Actualizando…",
  },
  settings: {
    title: "Preferencias",
    subtitle:
      "Configure las preferencias de la aplicación, el comportamiento de red y la integración.",
    general: "General",
    streaming: "Transmisión y Códecs",
    platform: "Integración del Sistema",
    language: "Idioma",
    languageDesc: "Elija el idioma de la interfaz.",
    antiMirrorTitle: "Protección Anti-Reflejo",
    antiMirrorDesc: "Oculta la ventana de las grabaciones para evitar bucles infinitos.",
    antiMirrorEnabled: "Activado (Oculto de capturas)",
    antiMirrorDisabled: "Desactivado (Visible)",
    audioCodec: "Códec de Audio",
    videoQuality: "Modo de Calidad",
    hotkeys: "Atajos de Teclado",
    hotkeyCycle: "Cambiar sesión activa del equipo",
    hotkeySingle: "Alternar vista única enfocado",
    hotkeyDual: "Alternar distribución dual lado a lado",
    hotkeyQuad: "Alternar matriz cuádruple de 4 pantallas (2×2)",
    hotkeyCommand: "Paleta de comandos y búsqueda",
    save: "Guardar Cambios",
    reset: "Restablecer",
  },
  modal: {
    connectTitle: "Conectar a Dispositivo Remoto",
    connectToPeer: "Conectar a",
    connectDesc:
      "Conéctese a un equipo con Oyna. Ingrese su dirección y, si el anfitrión muestra uno, el código de emparejamiento.",
    deviceLabel: "Etiqueta del Dispositivo",
    deviceLabelPlaceholder: "p. ej. Estación de Trabajo, PC de Sala, Mac Mini",
    hostnameOrIp: "Nombre de Host o IP",
    hostnamePlaceholder: "192.168.1.50 o workstation.local",
    port: "Puerto",
    pairingCode: "Código de emparejamiento (solo en memoria)",
    passwordPlaceholder: "Pegue el código de emparejamiento",
    connectingProgress: "Conectando y negociando…",
    connectButton: "Conectar",
    pairDevice: "Emparejar este dispositivo",
    pairCompareTitle: "Compare los códigos",
    pairCompareDesc:
      'Compruebe que este código y emblema coinciden con los del anfitrión. El anfitrión también debe pulsar "Emparejar este dispositivo".',
    pairCompareMatch: "Coinciden",
    pairCompareMismatch: "No coinciden",
  },
  hud: {
    missionControl: "Mission Control",
    appExpose: "App Exposé",
    spotlight: "Spotlight",
    taskView: "Vista de Tareas",
    desktop: "Escritorio",
    lock: "Bloquear",
    securityScreen: "Ctrl+Alt+Del",
    snapshot: "Captura PNG",
    exitFullscreen: "Salir",
    toggleFullscreen: "Pantalla Completa (F11)",
    stats: "Estadísticas",
    record: "Grabar",
    recording: "GRABANDO",
    audio: "Audio",
    muted: "Silenciado",
    scaling: "Escalado",
    swap: "Cambiar",
    pip: "Imagen en Imagen (PiP)",
    remotePresenter: "Presentador Remoto",
    switchMonitor: "Cambiar Monitor Remoto",
    activeController: "Mando",
    gameMode: "Modo Juegos",
    deskMode: "Modo Escritorio",
    pause: "Pausar",
    resume: "Reanudar",
  },
  fileDrop: {
    transferring: "Transfiriendo al Escritorio Remoto",
    complete: "Completado",
    dropToTransfer: "Suelte archivos para enviar al Escritorio Remoto",
    highSpeedHint:
      "Transferencia directa de alta velocidad a la carpeta Descargas mediante OynaStream",
    filePayload: "Carga de archivo",
  },
  telemetry: {
    title: "Telemetría de Estudio y Sincronización",
    closeTitle: "Cerrar panel (Ctrl+Shift+I)",
    transport: "Transporte",
    videoCodec: "Códec de Video",
    resolution: "Resolución",
    rendererShader: "Renderizador y Shader",
    streamRate: "Tasa de Flujo",
    presentRate: "Tasa de Presentación",
    networkRtt: "Latencia de Red (RTT)",
    clientDecode: "Decodificación Cliente",
    networkWire: "Red (Cable/Wi-Fi)",
    pixelThroughput: "Rendimiento de Píxeles",
    packetLoss: "Pérdida de Paquetes",
    qualityPreset: "Perfil de Calidad",
    videoFrames: "Cuadros de Video",
    refinementTiles: "Teselas de Refinamiento 4:4:4",
    multicastActive: "📡 Emisión Multicast LAN Activa",
    webGpuLabel: "WebGPU",
    canvas2dLabel: "Canvas2D Alternativo",
  },
  commands: {
    title: "Paleta Rápida de Comandos",
    searchPlaceholder: "Escriba un comando, gesto o nombre de máquina…",
    escToClose: "ESC para cerrar",
    noCommandsFound: "No se encontraron comandos coincidentes.",
    peersCategory: "Dispositivos",
    gesturesCategory: "Gestos",
    layoutCategory: "Distribución",
    actionsCategory: "Acciones",
    switchTo: "Cambiar a",
    activeBadge: "Activo",
    layoutSingle: "Vista Única (1×1)",
    layoutSplit: "Vista Dividida (1×2)",
    layoutQuad: "Matriz Cuádruple (2×2)",
    macMissionControl: "macOS: Mission Control (⌃↑)",
    macAppExpose: "macOS: App Exposé (⌃↓)",
    macSpotlight: "macOS: Búsqueda Spotlight (⌘Space)",
    macScreenshot: "macOS: Captura de Área (⌘⇧4)",
    winTaskView: "Windows/Linux: Vista de Tareas",
    winShowDesktop: "Windows/Linux: Mostrar Escritorio",
    winLock: "Windows/Linux: Bloquear Estación",
    winCtrlAltDel: "Windows/Linux: Pantalla de Seguridad",
    toggleFullscreen: "Alternar Pantalla Completa",
    toggleHostMode: "Alternar Compartir Este Equipo (Modo Servidor)",
    addRemoteDevice: "Añadir Dispositivo por IP / Hostname",
    captureSnapshot: "Capturar Instantánea PNG sin Pérdidas (📷)",
    disconnectActive: "Desconectar Dispositivo Activo",
    pauseStream: "Pausar Transmisión de Video (⏸)",
    resumeStream: "Reanudar Transmisión de Video (▶)",
  },
  session: {
    sidebarToggle: "Alternar Barra Lateral (Ctrl+B)",
    commandsButton: "Comandos",
    ctrlPassthrough: "Paso directo de Ctrl",
    ctrlCmdSwap: "Intercambio Ctrl ⌘",
    edgePortalOn: "Portal de Bordes: ACTIVO",
    edgePortalOff: "Portal de Bordes: INACTIVO",
    swapToPrimary: "Cambiar a Principal (Ctrl+2)",
    pairingModalTitle: "Conectar a",
    pairingModalDesc: "Pegue el código de emparejamiento que muestra el equipo remoto.",
    pairingModalPlaceholder: "Código de emparejamiento",
    reconnectingAttempt: "Reconectando (intento",
    disconnectedReason: "Desconectado:",
    disconnectedNotice: "Desconectado — Haga clic en Conectar para iniciar la sesión remota",
    closeStream: "Cerrar transmisión",
    failedToStream: "Error al transmitir:",
    tryAgain: "Reintentar",
    retry: "Reintentar",
    dismissError: "Descartar error",
    muteHost: "Silenciar anfitrión",
    playHostAudio: "Reproducir sonido del anfitrión (Opus)",
    pauseHost: "Pausar transmisión de video",
    resumeHost: "Reanudar transmisión de video",
    streamPaused: "Transmisión en Pausa",
    moveHere: "Mover aquí",
    takeBack: "Recuperar",
    takenOverNotice: "Esta sesión fue tomada por otro dispositivo.",
  },
  common: {
    cancel: "Cancelar",
    save: "Guardar",
    delete: "Eliminar",
    close: "Cerrar",
    copy: "Copiar",
    copied: "¡Copiado!",
    edit: "Editar",
    name: "Nombre",
    address: "Dirección IP",
    port: "Puerto",
  },
};

export const supportedLocales: { id: SupportedLocale; name: string; nativeName: string }[] = [
  { id: "en", name: "English", nativeName: "English" },
  { id: "ru", name: "Russian", nativeName: "Русский" },
  { id: "uz", name: "Uzbek", nativeName: "O‘zbekcha" },
  { id: "es", name: "Spanish", nativeName: "Español" },
];

const dictionaries: Record<SupportedLocale, Translations> = {
  en,
  ru,
  uz,
  es,
};

interface I18nContextValue {
  locale: SupportedLocale;
  setLocale: (loc: SupportedLocale) => void;
  t: Translations;
  supportedLocales: typeof supportedLocales;
}

const I18nContext = createContext<I18nContextValue>({
  locale: "en",
  setLocale: () => {},
  t: en,
  supportedLocales,
});

export const I18nProvider: React.FC<{ children: React.ReactNode }> = ({ children }) => {
  const [locale, setLocaleState] = useState<SupportedLocale>(() => {
    try {
      const saved = localStorage.getItem("oyna_locale");
      if (saved && saved in dictionaries) return saved as SupportedLocale;
      const navLang = navigator.language?.slice(0, 2).toLowerCase();
      if (navLang && navLang in dictionaries) return navLang as SupportedLocale;
    } catch {
      // ignore
    }
    return "en";
  });

  const setLocale = (loc: SupportedLocale) => {
    setLocaleState(loc);
    try {
      localStorage.setItem("oyna_locale", loc);
    } catch {
      // ignore
    }
  };

  const t = dictionaries[locale] || en;

  return React.createElement(
    I18nContext.Provider,
    { value: { locale, setLocale, t, supportedLocales } },
    children,
  );
};

export function useI18n(): I18nContextValue {
  return useContext(I18nContext);
}
