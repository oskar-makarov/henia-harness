import { remoteClient } from '../transport';
import { spaceClient } from './spaceClient';
import type { PanelTab } from '../state/store';

// Phone transports have session-only rights; desktop Office retains local controls.
export const localControlsAvailable = () => !remoteClient;

export const panelTabAvailable = (tab: PanelTab) => !remoteClient || tab === 'preview' || (!!spaceClient && tab === 'files');
