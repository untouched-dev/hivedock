import type { Locale } from './locales'

type DeepPartial<T> = {
  [K in keyof T]?: T[K] extends object ? DeepPartial<T[K]> : T[K]
}

/**
 * Targeted locale overlays for the 13 additional languages aligned with
 * bkg-know2plan (`de` is deeply translated for all shell/nav/auth/hub areas;
 * other locales translate core chrome and gracefully fall back to `en` per key).
 */
export const LOCALE_OVERLAYS: Partial<Record<Locale, DeepPartial<Record<string, unknown>>>> = {
  de: {
    common: {
      loading: 'Wird geladen…',
      save: 'Speichern',
      cancel: 'Abbrechen',
      delete: 'Löschen',
      refresh: 'Aktualisieren',
      close: 'Schließen',
      search: 'Suchen',
      copy: 'Kopieren',
      copied: 'Kopiert',
    },
    shell: {
      workspace: 'Agent-Arbeitsbereich',
      primaryNavigation: 'Hauptnavigation',
      searchPages: 'Seiten durchsuchen',
      skipToContent: 'Zum Inhalt springen',
      expandNavigation: 'Navigation ausklappen',
      collapseNavigation: 'Navigation einklappen',
    },
    nav: {
      memory: 'Gedächtnis',
      skills: 'Skills',
      mcpLibrary: 'MCP-Bibliothek',
      mcpServices: 'Dienste',
      mcpTools: 'Werkzeuge',
      mcpCalls: 'Aufrufe',
      mcpErrors: 'Fehler',
      plaza: 'Hive Plaza',
      usage: 'Nutzung',
      toolbox: 'Werkzeuge',
      ports: 'Ports',
      network: 'Netzwerk',
      envVars: 'Umgebungsvariablen',
      settings: 'Einstellungen',
      settingsGeneral: 'Allgemein',
      settingsLlm: 'Memory-Extraktion',
      settingsMemory: 'Gedächtnis & Suche',
      settingsCloud: 'Cloud & Backup',
      memoryOverview: 'Übersicht',
      memoryGraph: 'Memory Hive',
      memoryPending: 'Ausstehend',
      memoryOrganized: 'Organisiert',
      memoryDreaming: 'Dreaming',
      memoryLetter: 'Jahresbrief',
      memoryCapture: 'Erfassung',
      memoryInjection: 'Injektion',
      memoryUsage: 'Nutzung',
      skillsLocal: 'Lokale Skills',
      skillsPublished: 'Veröffentlicht',
      skillsCorpus: 'SkillCorpus',
      knowledgeVault: 'Wissens-Vault',
      codeGraph: 'Code-Graph',
      fleetSpecs: 'Specs & Sandboxes',
      workspaceBoard: 'Board & Tasks',
      agentPods: 'Agent-Pods',
      agentsRunners: 'Runner & Plugins',
      systemDoctor: 'System-Doctor',
    },
    auth: {
      subtitle: 'Mit autorisierter E-Mail & API-Key anmelden',
      emailLabel: 'E-Mail-Adresse',
      emailPlaceholder: 'du@domain.tld',
      apiKeyLabel: 'API-Key',
      apiKeyPlaceholder: 'hd_...',
      signIn: 'Bei HiveDock anmelden',
      signOut: 'Abmelden',
      sendKey: 'API-Key per E-Mail senden',
      sendKeySuccess: 'Falls diese E-Mail autorisiert ist, wurde der API-Key gesendet.',
      missingFields: 'Bitte E-Mail-Adresse und API-Key eingeben.',
      missingEmail: 'Bitte zuerst deine E-Mail-Adresse eingeben.',
    },
    filePicker: {
      titleSave: 'Datei auf Server speichern',
      titleDir: 'Server-Verzeichnis wählen',
      titleFiles: 'Dateien auf Server wählen',
      titleFile: 'Datei auf Server wählen',
      parentDir: 'Übergeordnetes Verzeichnis',
      homeDir: 'Home-Verzeichnis',
      go: 'Öffnen',
      newFolder: 'Neuer Ordner',
      newFolderPlaceholder: 'Ordnername…',
      create: 'Erstellen',
      empty: 'Leeres Verzeichnis',
      filename: 'Dateiname:',
      upload: 'Vom Computer hochladen',
      cancel: 'Abbrechen',
      save: 'Speichern',
      selectFolder: 'Ordner wählen',
      select: 'Auswählen',
    },
  },
  'es-ES': {
    nav: { memory: 'Memoria', skills: 'Habilidades', knowledgeVault: 'Bóveda', codeGraph: 'Grafo de código', workspaceBoard: 'Tablero y Tareas', agentPods: 'Pods', agentsRunners: 'Runners y Plugins', systemDoctor: 'Diagnóstico', settings: 'Ajustes' },
    auth: { signIn: 'Iniciar sesión en HiveDock', signOut: 'Cerrar sesión', sendKey: 'Enviar clave API por correo' },
  },
  fr: {
    nav: { memory: 'Mémoire', skills: 'Compétences', knowledgeVault: 'Coffre', codeGraph: 'Graphe de code', workspaceBoard: 'Tableau & Tâches', agentPods: 'Pods', agentsRunners: 'Runners & Plugins', systemDoctor: 'Diagnostic', settings: 'Paramètres' },
    auth: { signIn: 'Se connecter à HiveDock', signOut: 'Déconnexion', sendKey: 'Envoyer la clé API par e-mail' },
  },
  it: {
    nav: { memory: 'Memoria', skills: 'Competenze', knowledgeVault: 'Archivio', codeGraph: 'Grafo codice', workspaceBoard: 'Bacheca e Task', agentPods: 'Pod', agentsRunners: 'Runner e Plugin', systemDoctor: 'Diagnostica', settings: 'Impostazioni' },
    auth: { signIn: 'Accedi a HiveDock', signOut: 'Esci', sendKey: 'Invia chiave API via email' },
  },
  'pt-BR': {
    nav: { memory: 'Memória', skills: 'Habilidades', knowledgeVault: 'Cofre', codeGraph: 'Grafo de código', workspaceBoard: 'Quadro e Tarefas', agentPods: 'Pods', agentsRunners: 'Runners e Plugins', systemDoctor: 'Diagnóstico', settings: 'Configurações' },
    auth: { signIn: 'Entrar no HiveDock', signOut: 'Sair', sendKey: 'Enviar chave API por e-mail' },
  },
  tr: {
    nav: { memory: 'Bellek', skills: 'Yetenekler', knowledgeVault: 'Bilgi Kasası', codeGraph: 'Kod Grafiği', workspaceBoard: 'Pano ve Görevler', agentPods: 'Podlar', agentsRunners: 'Runner & Eklentiler', systemDoctor: 'Sistem Kontrolü', settings: 'Ayarlar' },
    auth: { signIn: 'HiveDock’a giriş yap', signOut: 'Çıkış yap', sendKey: 'API anahtarını e-postama gönder' },
  },
  ru: {
    nav: { memory: 'Память', skills: 'Навыки', knowledgeVault: 'База знаний', codeGraph: 'Граф кода', workspaceBoard: 'Доска и задачи', agentPods: 'Поды', agentsRunners: 'Раннеры и плагины', systemDoctor: 'Диагностика', settings: 'Настройки' },
    auth: { signIn: 'Войти в HiveDock', signOut: 'Выйти', sendKey: 'Отправить API-ключ на почту' },
  },
  uk: {
    nav: { memory: 'Пам’ять', skills: 'Навички', knowledgeVault: 'Сховище знань', codeGraph: 'Граф коду', workspaceBoard: 'Дошка і завдання', agentPods: 'Поди', agentsRunners: 'Раннери та плагіни', systemDoctor: 'Діагностика', settings: 'Налаштування' },
    auth: { signIn: 'Увійти в HiveDock', signOut: 'Вийти', sendKey: 'Надіслати API-ключ на пошту' },
  },
  id: {
    nav: { memory: 'Memori', skills: 'Keahlian', knowledgeVault: 'Brankas Pengetahuan', codeGraph: 'Graf Kode', workspaceBoard: 'Papan & Tugas', agentPods: 'Pod Agen', agentsRunners: 'Runner & Plugin', systemDoctor: 'Diagnostik', settings: 'Pengaturan' },
    auth: { signIn: 'Masuk ke HiveDock', signOut: 'Keluar', sendKey: 'Kirim kunci API ke email' },
  },
  ko: {
    nav: { memory: '메모리', skills: '스킬', knowledgeVault: '지식 저장소', codeGraph: '코드 그래프', workspaceBoard: '보드 및 작업', agentPods: '에이전트 팟', agentsRunners: '러너 및 플러그인', systemDoctor: '시스템 진단', settings: '설정' },
    auth: { signIn: 'HiveDock 로그인', signOut: '로그아웃', sendKey: '이메일로 API 키 받기' },
  },
  ar: {
    nav: { memory: 'الذاكرة', skills: 'المهارات', knowledgeVault: 'خزنة المعرفة', codeGraph: 'رسم الكود', workspaceBoard: 'اللوحة والمهام', agentPods: 'غرف الوكلاء', agentsRunners: 'المشغلات والإضافات', systemDoctor: 'فحص النظام', settings: 'الإعدادات' },
    auth: { signIn: 'تسجيل الدخول إلى HiveDock', signOut: 'تسجيل الخروج', sendKey: 'إرسال مفتاح API عبر البريد' },
  },
  fa: {
    nav: { memory: 'حافظه', skills: 'مهارت‌ها', knowledgeVault: 'خزانه دانش', codeGraph: 'گراف کد', workspaceBoard: 'برد و وظایف', agentPods: 'اتاق‌های عامل', agentsRunners: 'اجراگرها و افزونه‌ها', systemDoctor: 'عیب‌یابی سیستم', settings: 'تنظیمات' },
    auth: { signIn: 'ورود به HiveDock', signOut: 'خروج', sendKey: 'ارسال کلید API به ایمیل' },
  },
  'zh-TW': {
    nav: { memory: '記憶', skills: '技能', knowledgeVault: '知識庫文件', codeGraph: '程式碼圖譜', workspaceBoard: '任務看板', agentPods: '協作空間', agentsRunners: '執行器與外掛', systemDoctor: '系統診斷', settings: '設定' },
    auth: { signIn: '登入 HiveDock', signOut: '登出', sendKey: '將 API 金鑰寄送到我的信箱' },
  },
}
