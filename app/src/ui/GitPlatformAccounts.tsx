import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useSearchParams } from "react-router-dom";
import { ExternalLink } from "lucide-react";
import { api, errMessage, type GitProvider } from "../lib/ipc";
import { copyWithClear, isNeedReauth, tryBiometricReauth } from "../lib/secretsUi";
import { useApp } from "../store";
import { isMobilePlatform } from "../lib/platform";
import { Card, FieldLabel, Badge, ErrorDialog } from "./common";
import { OptionSelect } from "./OptionSelect";
import { PatGuideDialog } from "./PatGuideDialog";
import { ReauthDialog } from "./ReauthDialog";
import { GitHubConnectionsPanel } from "./GitHubConnections";

export function GitPlatformAccounts({ writesLocked, fromIdentity = false }: { writesLocked: boolean; fromIdentity?: boolean }) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const [params] = useSearchParams();
  const requested = params.get("provider");
  const [provider, setProvider] = useState<GitProvider>(requested === "gitlab" || requested === "gitee" ? requested : "github");
  const [oauthBusy, setOauthBusy] = useState(false);
  const [patBusy, setPatBusy] = useState(false);
  const busy = oauthBusy || patBusy;
  const status = useApp(s => s.status);
  const nativeGitHub = provider === "github" && !isMobilePlatform();
  return <Card title={t("githubAuth.platformAccounts")} actions={fromIdentity && <button type="button" className="btn sm" disabled={busy} onClick={() => navigate("/identities/new")}>{t("githubAuth.wizardReturn")}</button>}>
    <div className="stack" data-testid="git-platform-accounts">
      <div className="choice-row" role="group" aria-label={t("pat.platformLabel")}>
        {(["github", "gitlab", "gitee"] as const).map(id => <button key={id} type="button" className={`choice${provider === id ? " on" : ""}`} aria-pressed={provider === id} disabled={busy}
          onClick={() => setProvider(id)}>{t(`pat.platform.${id}`)}</button>)}
      </div>
      {!status?.unlocked ? <div className="callout info sm">{t("githubAuth.unlockFirst")}</div> : <div key={`${status.workspaceId}:${provider}`} id={nativeGitHub ? "setting-github-connection" : "setting-git-pat"} className="stack">
        {nativeGitHub ? <>
          <GitHubConnectionsPanel onBusyChange={setOauthBusy} />
          <details open={params.get("connect") === "pat" ? true : undefined}>
            <summary>{t("githubAuth.otherMethods")}</summary>
            <div className="stack" style={{ marginTop: 12 }}>
              <div className="field-label">{t("githubAuth.patMethod")}</div>
              <GithubPatSettings writesLocked={writesLocked} fixedProvider="github" onBusyChange={setPatBusy} />
            </div>
          </details>
        </> : <GithubPatSettings writesLocked={writesLocked} fixedProvider={provider} onBusyChange={setPatBusy} />}
      </div>}
    </div>
  </Card>;
}

const PAT_PROVIDERS: { id: GitProvider; tokenUrl: string }[] = [
  { id: "github", tokenUrl: "https://github.com/settings/tokens/new" },
  { id: "gitlab", tokenUrl: "https://gitlab.com/-/user_settings/personal_access_tokens" },
  { id: "gitee", tokenUrl: "https://gitee.com/profile/personal_access_tokens" },
];

const PAT_MASK = "••••••••••••••••••••";

export function GithubPatSettings({ writesLocked, fixedProvider, onBusyChange }: { writesLocked: boolean; fixedProvider?: GitProvider; onBusyChange?: (busy: boolean) => void }) {
  const { t } = useTranslation();
  const [searchParams] = useSearchParams();
  const requestedProvider = searchParams.get("provider");
  const [selectedProvider, setProvider] = useState<GitProvider>(requestedProvider === "gitlab" || requestedProvider === "gitee" ? requestedProvider : "github");
  const provider = fixedProvider ?? selectedProvider;
  const [configured, setConfigured] = useState(false);
  const [login, setLogin] = useState("");
  const [token, setToken] = useState("");
  const [revealed, setRevealed] = useState<string | null>(null);
  const [plain, setPlain] = useState(false);
  const [replacing, setReplacing] = useState(false);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  const [msg, setMsg] = useState("");
  const [guideOpen, setGuideOpen] = useState(false);
  const [reauth, setReauth] = useState<null | ((pw: string) => Promise<void>)>(null);
  useEffect(() => { onBusyChange?.(busy || !!reauth); return () => onBusyChange?.(false); }, [busy, reauth, onBusyChange]);
  const reauthCancel = useRef<(() => void) | null>(null);
  const platLabel = t(`pat.platform.${provider}`);
  const showSaved = configured && !replacing;
  const TokenSection = showSaved ? "details" : "div";

  async function refresh(next = provider) {
    const s = await api.gitPatStatus(next);
    setConfigured(s.configured);
    if (!s.configured) {
      setLogin("");
      setRevealed(null);
      setPlain(false);
      setReplacing(false);
    }
  }

  async function withAuth<T>(fn: (pw?: string) => Promise<T>): Promise<T | undefined> {
    try {
      return await fn();
    } catch (e) {
      if (!isNeedReauth(e)) {
        setErr(errMessage(e));
        return;
      }
      if (await tryBiometricReauth()) {
        try {
          return await fn();
        } catch (err) {
          if (!isNeedReauth(err)) {
            setErr(errMessage(err));
            return;
          }
        }
      }
      return await new Promise<T | undefined>((resolve) => {
        reauthCancel.current = () => {
          reauthCancel.current = null;
          setReauth(null);
          resolve(undefined);
        };
        setReauth(() => async (pw: string) => {
          try {
            const r = await fn(pw);
            reauthCancel.current = null;
            setReauth(null);
            resolve(r);
          } catch (err) {
            throw new Error(errMessage(err));
          }
        });
      });
    }
  }

  async function ensureRevealed(): Promise<string | undefined> {
    if (revealed) return revealed;
    const token = await withAuth((pw) => api.revealGitPat(provider, pw));
    if (token) setRevealed(token);
    return token;
  }

  useEffect(() => {
    refresh(provider).catch((e) => setErr(errMessage(e)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [provider]);

  async function save() {
    if (!token.trim()) return setErr(t("pat.needToken", { platform: platLabel }));
    setErr("");
    setMsg("");
    setBusy(true);
    try {
      await api.setGitPat(provider, token.trim());
      const name = await api.testGitPat(provider);
      setLogin(name);
      setConfigured(true);
      setToken("");
      setRevealed(null);
      setPlain(false);
      setReplacing(false);
      setMsg(t("pat.saved", { name, platform: platLabel }));
    } catch (e) {
      setErr(errMessage(e));
    } finally {
      setBusy(false);
    }
  }

  async function test() {
    setErr("");
    setMsg("");
    setBusy(true);
    try {
      const name = await api.testGitPat(provider);
      setLogin(name);
      setMsg(t("pat.tested", { name, platform: platLabel }));
    } catch (e) {
      setErr(errMessage(e));
    } finally {
      setBusy(false);
    }
  }

  async function clear() {
    setErr("");
    setMsg("");
    setBusy(true);
    try {
      await api.clearGitPat(provider);
      setConfigured(false);
      setLogin("");
      setToken("");
      setRevealed(null);
      setPlain(false);
      setReplacing(false);
      setMsg(t("pat.cleared"));
    } catch (e) {
      setErr(errMessage(e));
    } finally {
      setBusy(false);
    }
  }

  const tokenPage = PAT_PROVIDERS.find((p) => p.id === provider)?.tokenUrl ?? PAT_PROVIDERS[0].tokenUrl;

  return (
    <div className="stack">
      <ErrorDialog message={err} onClose={() => setErr("")} />
      {msg && <div className="callout info">{msg}</div>}
      {guideOpen && (
        <PatGuideDialog provider={provider} tokenUrl={tokenPage} onClose={() => setGuideOpen(false)} />
      )}
      {reauth && (
        <ReauthDialog
          hint={t("pat.reauthHint")}
          onCancel={() => reauthCancel.current?.()}
          onConfirm={(pw) => reauth(pw)}
        />
      )}

      {!fixedProvider && <div className="field">
        <FieldLabel name={t("pat.platformLabel")} tip={t(`pat.cardHint.${provider}`)} />
        <div className="row" style={{ flexWrap: "wrap", gap: 6, alignItems: "center" }}>
          <OptionSelect
            title={t("pat.platformLabel")}
            value={provider}
            onChange={(next) => {
              setProvider(next as GitProvider);
              setToken("");
              setRevealed(null);
              setPlain(false);
              setReplacing(false);
              setMsg("");
              setErr("");
            }}
            options={PAT_PROVIDERS.map((p) => ({
              value: p.id,
              label: t(`pat.platform.${p.id}`),
            }))}
          />
          <button type="button" className="btn ghost sm" onClick={() => setGuideOpen(true)}>
            {t("pat.guideOpen")}
          </button>
          <button type="button" className="btn ghost sm" onClick={() => api.openUrl(tokenPage)}>
            <ExternalLink size={12} style={{ marginRight: 3 }} />
            {t("pat.openTokenPage", { platform: platLabel })}
          </button>
        </div>
      </div>}
      <div className="kv">
        <span className="muted">{t("pat.status")}</span>
        <span>
          {configured ? (
            <Badge kind="good">{t("pat.configured")} {login ? `· ${login}` : ""}</Badge>
          ) : (
            <Badge kind="warn">{t("pat.unconfigured")}</Badge>
          )}
        </span>
      </div>
      <TokenSection key={showSaved ? "saved" : "input"}>
        {showSaved && <summary>{t("githubAuth.connectionDetails")}</summary>}
        <div className="stack" style={{ marginTop: showSaved ? 10 : 0 }}>
      <div className="field">
        <FieldLabel
          name={showSaved ? t("pat.savedToken") : t("pat.newToken")}
          tip={t(`pat.tokenTip.${provider}`)}
        />
        {showSaved ? (
          <div className="row" style={{ flexWrap: "wrap", gap: 6 }}>
            <input
              className="input mono"
              type={plain && revealed ? "text" : "password"}
              autoComplete="off"
              readOnly
              value={plain && revealed ? revealed : PAT_MASK}
              style={{ flex: 1, minWidth: 180, letterSpacing: plain && revealed ? "normal" : "0.12em" }}
            />
            <button
              type="button"
              className="btn sm"
              disabled={busy}
              onClick={() => {
                void (async () => {
                  if (plain && revealed) {
                    setPlain(false);
                    return;
                  }
                  const got = await ensureRevealed();
                  if (got) setPlain(true);
                })();
              }}
            >
              {plain && revealed ? t("pat.hide") : t("pat.show")}
            </button>
            <button
              type="button"
              className="btn sm"
              disabled={busy}
              onClick={() => {
                void (async () => {
                  const got = await ensureRevealed();
                  if (got) await copyWithClear(got);
                })();
              }}
            >
              {t("common.copy")}
            </button>
            <button
              type="button"
              className="btn ghost sm"
              disabled={busy || writesLocked}
              onClick={() => {
                setReplacing(true);
                setToken("");
                setRevealed(null);
                setPlain(false);
              }}
            >
              {t("pat.replace")}
            </button>
          </div>
        ) : (
          <input
            className="input mono"
            type="password"
            autoComplete="off"
            placeholder={t(`pat.tokenPh.${provider}`)}
            value={token}
            onChange={(e) => setToken(e.target.value)}
          />
        )}
      </div>
      <div className="row" style={{ flexWrap: "wrap", marginTop: 4 }}>
        {!showSaved && (
          <button type="button" className="btn primary sm" disabled={busy || writesLocked || !token.trim()} onClick={() => void save()}>
            {busy ? t("pat.working") : t("pat.saveTest")}
          </button>
        )}
        {replacing && (
          <button
            type="button"
            className="btn ghost sm"
            disabled={busy}
            onClick={() => {
              setReplacing(false);
              setToken("");
            }}
          >
            {t("common.cancel")}
          </button>
        )}
        <button type="button" className="btn sm" disabled={busy || !configured} onClick={() => void test()}>
          {busy ? t("pat.working") : t("pat.test")}
        </button>
        <button type="button" className="btn ghost sm" disabled={busy || writesLocked || !configured} onClick={clear}>
          {t("pat.clear")}
        </button>
      </div>
      {fixedProvider && <div className="row" style={{ flexWrap: "wrap" }}>
        <button type="button" className="btn ghost sm" onClick={() => setGuideOpen(true)}>{t("pat.guideOpen")}</button>
        <button type="button" className="btn ghost sm" onClick={() => void api.openUrl(tokenPage)}>{t("pat.openTokenPage", { platform: platLabel })}</button>
      </div>}
      </div></TokenSection>
    </div>
  );
}
