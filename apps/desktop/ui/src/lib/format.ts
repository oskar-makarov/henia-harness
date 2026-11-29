export const cx = (...parts: (string | false | null | undefined)[]) => parts.filter(Boolean).join(' ');

// Every format follows the language of the interface, see i18n.
export { fmtAgo, fmtClock, fmtCost, fmtCost as fmtPrice, fmtDuration, fmtDecimal, fmtIn, fmtMessageTime, fmtNumber, fmtPercent, fmtSpan, fmtTokens, fmtWhen, isToday } from '../i18n';
