import React, { type MutableRefObject } from "react";
import { motion, AnimatePresence } from "motion/react";
import { ChevronDown, ChevronUp, CornerDownLeft, RefreshCw, X } from "lucide-react";
import { t } from "../../../i18n";
import type { SuggestionCandidate } from "./shared";

interface PromptSuggestionsPopoverProps {
  showSuggestions: boolean;
  triggerMode: "@" | "/" | null;
  triggerStart: number;
  suggestions: SuggestionCandidate[];
  activeIndex: number;
  setActiveIndex: (index: number) => void;
  activeItemRef: MutableRefObject<HTMLDivElement | null>;
  suggestionsListRef: MutableRefObject<HTMLDivElement | null>;
  commandsLoading: boolean;
  commandsError: string;
  refreshCommands: () => void;
  dismissSuggestions: () => void;
  applySuggestion: (item: SuggestionCandidate) => void;
}

export const PromptSuggestionsPopover: React.FC<PromptSuggestionsPopoverProps> = ({
  showSuggestions,
  triggerMode,
  triggerStart,
  suggestions,
  activeIndex,
  setActiveIndex,
  activeItemRef,
  suggestionsListRef,
  commandsLoading,
  commandsError,
  refreshCommands,
  dismissSuggestions,
  applySuggestion,
}) => (
  <AnimatePresence>
    {showSuggestions && (
      <motion.div
        key="prompt-box-suggestions-popover"
        className="prompt-box-suggestions-popover"
        initial={{ opacity: 0, y: 6 }}
        animate={{ opacity: 1, y: 0 }}
        exit={{ opacity: 0, y: 4 }}
        transition={{ duration: 0.14, ease: [0.16, 1, 0.3, 1] }}
        onMouseDown={(e) => e.preventDefault()}
      >
        <div className="prompt-box-suggestions-header">
          <span className="suggestions-header-title">
            {triggerMode === "@" ? (
              <span>{t("提及项目文件")}</span>
            ) : (
              <span>{t("指令与技能")}</span>
            )}
          </span>
          <span className="suggestions-header-actions">
            {triggerMode === "/" && triggerStart === 0 && (
              <button
                type="button"
                className="suggestions-header-refresh-btn"
                aria-label={t("刷新指令")}
                title={t("刷新指令")}
                disabled={commandsLoading}
                aria-busy={commandsLoading}
                onClick={refreshCommands}
              >
                <RefreshCw size={12} className={commandsLoading ? "spin-icon" : undefined} />
              </button>
            )}
            <span className="suggestions-header-hints" aria-hidden="true">
              <kbd className="key-hint">
                <ChevronUp size={10} />
                <ChevronDown size={10} />
              </kbd>
              <span className="hint-label">{t("选择")}</span>
              <kbd className="key-hint">
                <CornerDownLeft size={10} />
              </kbd>
              <kbd className="key-hint">Tab</kbd>
              <span className="hint-label">{t("确认")}</span>
              <kbd className="key-hint">Esc</kbd>
              <span className="hint-label">{t("关闭建议")}</span>
            </span>
            <button
              type="button"
              className="suggestions-header-close-btn"
              onClick={(e) => {
                e.preventDefault();
                e.stopPropagation();
                dismissSuggestions();
              }}
              aria-label={t("关闭 (Esc)")}
            >
              <X size={12} />
            </button>
          </span>
        </div>
        <div className="prompt-box-suggestions-list" ref={suggestionsListRef}>
          {triggerMode === "/" && triggerStart === 0 && commandsError && (
            <div className="prompt-box-suggestions-empty" role="status">
              {commandsError} <button type="button" onClick={refreshCommands}>{t("重试")}</button>
            </div>
          )}
          {suggestions.length === 0 ? (
            !((triggerMode === "/" && triggerStart === 0) && (commandsLoading || commandsError)) && (
              <div className="prompt-box-suggestions-empty">{t("未找到匹配候选")}</div>
            )
          ) : (
            suggestions.map((item, idx) => {
              const isActive = idx === activeIndex;
              return (
                <div
                  key={item.id}
                  className={`prompt-box-suggestion-item ${isActive ? "active" : ""}`}
                  data-model={item.isModel || undefined}
                  onClick={() => applySuggestion(item)}
                  onMouseEnter={() => setActiveIndex(idx)}
                  ref={isActive ? activeItemRef : undefined}
                >
                  <div className="suggestion-item-main">
                    <div className="suggestion-item-title-row">
                      <span className="suggestion-item-title">{item.title}</span>
                      {item.badge && (
                        <span className={`suggestion-item-badge ${item.type}`}>
                          {item.badge}
                        </span>
                      )}
                    </div>
                    {item.subtitle && (
                      <span className="suggestion-item-subtitle">
                        {item.subtitle}
                      </span>
                    )}
                  </div>
                </div>
              );
            })
          )}
        </div>
      </motion.div>
    )}
  </AnimatePresence>
);
