import type { FC } from "react";
import { OrchardLogo } from "../design/BrandLogo";
import { SettingsIcon } from "../design/icons";
import { useConsoleCopy } from "../design/consoleCopy";
export type MainNavTab = "devices" | "sessions" | "settings";
interface Props {
  currentTab: MainNavTab;
  onSelectTab: (tab: MainNavTab) => void;
  onlineCount: number;
  hidden?: boolean;
}
export const NavigationRail: FC<Props> = ({ currentTab, onSelectTab, onlineCount, hidden }) => {
  const c = useConsoleCopy();
  if (hidden) return null;
  return (
    <header className="app-bar">
      <OrchardLogo size={30} />
      <nav aria-label={c.navigation}>
        <button
          aria-current={currentTab === "devices" ? "page" : undefined}
          onClick={() => onSelectTab("devices")}
        >
          {c.connect}
        </button>
        <button
          aria-current={currentTab === "sessions" ? "page" : undefined}
          onClick={() => onSelectTab("sessions")}
        >
          {c.sessions}
          {onlineCount > 0 && <span className="session-count">{onlineCount}</span>}
        </button>
      </nav>
      <button
        className="settings-link"
        aria-current={currentTab === "settings" ? "page" : undefined}
        onClick={() => onSelectTab("settings")}
      >
        <SettingsIcon size={18} />
        {c.settings}
      </button>
    </header>
  );
};
