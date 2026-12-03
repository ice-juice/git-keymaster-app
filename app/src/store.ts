import { create } from "zustand";
import { api, type VaultStatus } from "./lib/ipc";
import { type ThemeMode, getSavedTheme, applyTheme } from "./lib/theme";
import {
  getUnlockAnimEnabled,
  setUnlockAnimEnabledStored,
  getUnlockAnimStyle,
  setUnlockAnimStyleStored,
  type UnlockAnimStyle,
  prefersReducedMotion,
} from "./lib/prefs";
import { forgetAgentStatus } from "./lib/agentCache";
import { createLatestReader } from "./shared/latestRead";
import { clearAllDrafts } from "./shared/noteDrafts";
import { invalidateSensitiveAssets } from "./lib/secureAssets";
import { acceptSecurityGate, OPEN_SECURITY_GATE, type SecurityGate } from "./shared/securityGate";
import { invalidateRecoverySession } from "./shared/recoverySession";

type StatusPull = { ok: true; status: VaultStatus } | { ok: false };

const pullVaultStatus = createLatestReader<StatusPull>();

interface AppStore {
  securityGate: SecurityGate;
  applySecurityGate: (gate: SecurityGate) => void;
  status: VaultStatus | null;
  loading: boolean;
  statusError: boolean;
  theme: ThemeMode;
  writesLocked: boolean;
  startupNote: string;
  dataVersion: number;
  unlockAnimEnabled: boolean;
  unlockAnimStyle: UnlockAnimStyle;
  playUnlockAnim: boolean;
  animPreviewStyle?: UnlockAnimStyle;
  animPlayId: number;
  setTheme: (t: ThemeMode) => void;
  toggleTheme: () => void;
  setWritesLock: (locked: boolean, note?: string | null) => void;
  bumpData: () => void;
  setUnlockAnimEnabled: (on: boolean) => void;
  setUnlockAnimStyle: (style: UnlockAnimStyle) => void;
  startUnlockAnim: (style?: UnlockAnimStyle) => void;
  endUnlockAnim: () => void;
  refresh: () => Promise<void>;
  lock: () => Promise<void>;
}

const initialTheme = getSavedTheme();
applyTheme(initialTheme);

export const useApp = create<AppStore>((set, get) => ({
  securityGate: OPEN_SECURITY_GATE,
  applySecurityGate: (incoming) => {
    const previous = get().securityGate;
    const gate = acceptSecurityGate(previous, incoming);
    if (gate === previous) return;
    if (gate.covered) {
      invalidateSensitiveAssets();
      clearAllDrafts();
      set(s => ({ securityGate: gate, status: s.status ? { ...s.status, unlocked: false } : null,
        playUnlockAnim: false, dataVersion: s.dataVersion + 1 }));
    } else set({ securityGate: gate });
  },
  status: null,
  loading: true,
  statusError: false,
  theme: initialTheme,
  writesLocked: false,
  startupNote: "",
  dataVersion: 0,
  unlockAnimEnabled: getUnlockAnimEnabled(),
  unlockAnimStyle: getUnlockAnimStyle(),
  playUnlockAnim: false,
  animPreviewStyle: undefined,
  animPlayId: 0,
  setWritesLock: (locked, note) => {
    set({ writesLocked: locked, startupNote: note ?? "" });
  },
  bumpData: () => set((s) => ({ dataVersion: s.dataVersion + 1 })),
  setUnlockAnimEnabled: (on: boolean) => {
    setUnlockAnimEnabledStored(on);
    set({ unlockAnimEnabled: on });
  },
  setUnlockAnimStyle: (style: UnlockAnimStyle) => {
    setUnlockAnimStyleStored(style);
    set({ unlockAnimStyle: style });
  },
  startUnlockAnim: (style?: UnlockAnimStyle) =>
    !prefersReducedMotion() && set((s) => ({
      playUnlockAnim: true,
      animPreviewStyle: style,
      animPlayId: s.animPlayId + 1,
    })),
  endUnlockAnim: () => set({ playUnlockAnim: false, animPreviewStyle: undefined }),
  setTheme: (t: ThemeMode) => {
    applyTheme(t);
    set({ theme: t });
  },
  toggleTheme: () => {
    const cur = get().theme;
    const next: ThemeMode = cur === "light" ? "dark" : cur === "dark" ? "navy" : "light";
    applyTheme(next);
    set({ theme: next });
  },
  refresh: async () => {
    const securityGeneration = get().securityGate.generation;
    await pullVaultStatus(
      async () => {
        try {
          return { ok: true, status: await api.vaultStatus() };
        } catch {
          // 读状态失败不能当成「未初始化」，否则会误进引导页。
          return { ok: false };
        }
      },
      (result) => {
        if (get().securityGate.generation !== securityGeneration) return;
        if (!result.ok) {
          invalidateSensitiveAssets();
          set({ loading: false, statusError: true });
          return;
        }
        const previous = get().status;
        if (previous?.unlocked !== result.status.unlocked || previous?.workspaceId !== result.status.workspaceId || previous?.workspacePath !== result.status.workspacePath) {
          invalidateSensitiveAssets();
          clearAllDrafts();
        }
        set({
          status: get().securityGate.covered ? { ...result.status, unlocked: false } : result.status,
          loading: false,
          statusError: false,
          writesLocked: !!result.status.writesLocked,
          startupNote: result.status.startupNote ?? "",
        });
      },
    );
  },
  lock: async () => {
    invalidateRecoverySession("manualLock");
    invalidateSensitiveAssets();
    await api.vaultLock();
    forgetAgentStatus();
    // 内存里的备忘录草稿也要丢，否则重新解锁还能读到上一个人没保存的正文。
    clearAllDrafts();
    set({ playUnlockAnim: false, writesLocked: false, startupNote: "" });
    await get().refresh();
  },
}));
