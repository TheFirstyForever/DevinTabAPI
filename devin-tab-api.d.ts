// ============================================================================
// devin-tab-api.d.ts
//
// Type declarations for the Devin Desktop tab-plugin SDK (`window.DevinTabAPI`).
//
// Usage: drop this file anywhere inside your TypeScript project (it is a global
// ambient declaration file — no import needed). Then:
//
//   window.DevinTabAPI.registerTab({
//     id: 'my-tab',
//     title: 'My Tab',
//     mount(container, context) {
//       container.textContent = 'theme: ' + context.ui.theme;
//       return () => { /* cleanup on unmount */ };
//     },
//   });
//
// All SDK modules on TabContext are typed as required, but host versions may
// omit individual modules — feature-check at runtime before use.
// ============================================================================

/** Unsubscribe / teardown function returned by every registration API. */
type DevinTabUnsubscribe = () => void;

/** Color theme of the host client. */
type DevinTabTheme = 'dark' | 'light';

/** Lifecycle status shown on the tab strip. */
type DevinTabStatus = 'idle' | 'running' | 'error' | 'done';

/** Toast notification severity level. */
type DevinTabToastType = 'info' | 'success' | 'warning' | 'error';

/** Kind of session the host window is attached to. */
type DevinTabSessionMode = 'local' | 'cloud' | 'acp';


/** Snapshot of the session the host switched to. */
interface DevinTabSessionInfo {
  id: string;
  mode: string;
  workspacePath: string | null;
}

/**
 * Interaction with the session's chat input.
 */
interface DevinTabChatAPI {
  /** Insert text into the chat input box without sending it. */
  insertPrompt(text: string): void;
  /** Send a chat message programmatically, as if the user submitted it. */
  sendMessage(text: string): Promise<void>;
}

/**
 * Control over this tab's own chrome in the tab strip.
 */
interface DevinTabSelfAPI {
  /** Lifecycle status reflected on the tab strip (spinner, dot, …). */
  setStatus(status: DevinTabStatus): void;
  /** Override the tab strip title. */
  setTitle(title: string): void;
}

/**
 * Information about the session the host window is attached to,
 * plus tab visibility lifecycle.
 */
interface DevinTabSessionAPI {
  /** Current session id. */
  readonly id: string;
  /** Session kind. */
  readonly mode: DevinTabSessionMode;
  /** Local workspace path, or null for sessions without one. */
  readonly workspacePath: string | null;
  /**
   * Fires when the host window switches to a different session.
   * Returns an unsubscribe function.
   */
  onSwitch(cb: (newSession: DevinTabSessionInfo) => void): DevinTabUnsubscribe;
  /**
   * Fires when this tab becomes visible or hidden.
   * Returns an unsubscribe function.
   */
  onVisibilityChange(cb: (isVisible: boolean) => void): DevinTabUnsubscribe;
}

/**
 * Host UI integration: theme detection and toast notifications.
 */
interface DevinTabUIAPI {
  /** Current color theme of the client. */
  readonly theme: DevinTabTheme;
  /**
   * Fires when the client theme changes. Returns an unsubscribe function.
   */
  onThemeChange(cb: (theme: DevinTabTheme) => void): DevinTabUnsubscribe;
  /** Show a transient toast notification in the client's UI. */
  showToast(message: string, type?: DevinTabToastType): void;
}

/**
 * JSON-RPC bridge to the tab's backend process, routed through the
 * devin-tab-cli daemon (ws://127.0.0.1:8793). See docs/daemon-protocol.md.
 *
 * The runtime knows the tab's own id, so methods are invoked by bare name
 * (`invoke('subagents.list', …)`), and pushes arrive per channel.
 * Invokes reject after a 30 s timeout or when the daemon is unreachable;
 * messages sent while disconnected are queued and flushed on reconnect,
 * and channel subscriptions are transparently re-sent after every reconnect.
 */
interface DevinTabRpcAPI {
  /**
   * Call a backend method. Resolves with the backend's result payload,
   * rejects on daemon/backend errors or timeout.
   */
  invoke<T = any>(method: string, params?: any): Promise<T>;
  /**
   * Listen to a backend push channel (e.g. 'subagents:update').
   * Multiple callbacks per channel are allowed.
   * Returns an unsubscribe function.
   */
  subscribe(channel: string, cb: (payload: any) => void): DevinTabUnsubscribe;
}

/**
 * Keyboard shortcut registration.
 */
interface DevinTabCommandsAPI {
  /**
   * Register a global shortcut (e.g. 'Alt+S') with a palette title.
   * Returns an unregister function.
   */
  register(shortcut: string, title: string, handler: () => void): DevinTabUnsubscribe;
}

/**
 * The full context object passed to a tab's mount() function.
 */
interface TabContext {
  chat: DevinTabChatAPI;
  tab: DevinTabSelfAPI;
  session: DevinTabSessionAPI;
  ui: DevinTabUIAPI;
  rpc: DevinTabRpcAPI;
  commands: DevinTabCommandsAPI;
}

/**
 * Tab plugin definition registered with the host.
 */
interface DevinTabDef {
  /** Unique tab id, matching devin-tab.json. */
  id: string;
  /** Title shown on the tab strip. */
  title: string;
  /**
   * Icon for the tab strip — an inline SVG string or a
   * data: URL. Optional; the host falls back to a default glyph.
   */
  icon?: string;
  /**
   * Called when the tab is instantiated. Receives the tab's root container
   * and the SDK context. May return a cleanup function that runs on unmount.
   */
  mount(container: HTMLElement, context: TabContext): void | (() => void);
  /** Optional explicit unmount hook, called before the container is dropped. */
  unmount?(): void;
}

/**
 * The plugin registrar exposed by the host on window.DevinTabAPI.
 */
interface DevinTabAPI {
  /** Register a tab definition. Call once, at plugin top level. */
  registerTab(def: DevinTabDef): void;
}

interface Window {
  DevinTabAPI: DevinTabAPI;
}

/** Allows bare `DevinTabAPI` references (without the `window.` prefix). */
declare var DevinTabAPI: DevinTabAPI;
