import { Hash, KeyRound, PackageOpen, QrCode, Radio, ShieldCheck, Sparkles } from "lucide-react";
import { Link } from "react-router-dom";
import { useTranslation } from "react-i18next";
import { PageHead } from "../../ui/common";

type HubCard = {
  id: string;
  to: string;
  title: string;
  icon: typeof Sparkles;
};

export function ToolsHub() {
  const { t } = useTranslation();
  const cards: HubCard[] = [
    { id: "password", to: "/tools/password", title: t("home.toolPassword"), icon: Sparkles },
    { id: "crypto", to: "/tools/crypto", title: t("home.toolCrypto"), icon: Hash },
    { id: "qr", to: "/tools/qr", title: t("home.toolQr"), icon: QrCode },
    { id: "certs", to: "/tools/certs", title: t("tools.certsTitle"), icon: ShieldCheck },
    { id: "filebeam", to: "/tools/filebeam", title: t("tools.fileBeamTitle"), icon: Radio },
    { id: "locker", to: "/tools/locker", title: t("tools.lockerTitle"), icon: PackageOpen },
    { id: "ssh", to: "/tools/ssh", title: t("tools.sshTitle"), icon: KeyRound },
  ];

  return (
    <div className="stack-lg tools-page">
      <PageHead title={t("nav.tools")} />
      <div className="tools-hub-grid">
        {cards.map((card) => {
          const Icon = card.icon;
          return (
            <Link key={card.to} to={card.to} className={`tools-hub-card tone-${card.id}`}>
              <span className="tools-pick-icon">
                <Icon size={18} />
              </span>
              <span className="tools-pick-title">{card.title}</span>
            </Link>
          );
        })}
      </div>
    </div>
  );
}
