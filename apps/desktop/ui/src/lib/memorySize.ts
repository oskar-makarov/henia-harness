import { fmtNumber, t } from '../i18n';

/** Memory as people read it: MB below a gigabyte, GB above. */
export function fmtMemory(bytes: number): string {
  const mb = bytes / 1_048_576;
  return mb >= 1024 ? t('proc.gb', { n: fmtNumber(Math.round((mb / 1024) * 10) / 10) }) : t('proc.mb', { n: fmtNumber(Math.round(mb)) });
}
