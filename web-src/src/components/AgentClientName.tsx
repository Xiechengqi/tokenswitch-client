import { ClaudeIcon, CodexIcon, GeminiIcon } from "@/components/BrandIcons";
import { ProviderIcon } from "@/components/ProviderIcon";
import { agentClientDisplayName } from "@/lib/agentClients";
// Unmodified microsoft/FreeHand favicon (MIT), see docs/legal/third-party-notices.md.
// Vite only serves files inside web-src, so the Web copy lives with the other marks.
import FreeHandSvg from "@/icons/extracted/freehand.svg?url";

export function AgentMark({ family }: { family: string }) {
  switch (family) {
    case "claude-code":
      return <ClaudeIcon />;
    case "codex":
      return <CodexIcon />;
    case "gemini-cli":
      return <GeminiIcon />;
    case "grok":
    case "opencode":
    case "workbuddy":
    case "codebuddy":
      return <ProviderIcon icon={family} name={agentClientDisplayName(family)} size={16} />;
    case "pi":
      return <span className="text-base font-bold leading-none">π</span>;
    case "freehand":
      // Multicolour mark with gradient ids: an <img> keeps it isolated.
      return <img src={FreeHandSvg} alt="" width={16} height={16} className="h-4 w-4 object-contain" />;
    case "agy":
      return (
        <svg viewBox="0 0 20 20" width="16" height="16" fill="none" stroke="currentColor" strokeWidth="2.8" strokeLinecap="round">
          <path d="M2 17C6 16 6 3 10 3s4 13 8 14" />
        </svg>
      );
    default:
      return null;
  }
}

export function AgentClientName({ family, label }: { family: string; label?: string }) {
  return (
    <span className="inline-flex max-w-full items-center gap-1 align-middle">
      <span aria-hidden className="inline-flex shrink-0 items-center empty:hidden">
        <AgentMark family={family} />
      </span>
      <span className="break-words">{label ?? agentClientDisplayName(family)}</span>
    </span>
  );
}
