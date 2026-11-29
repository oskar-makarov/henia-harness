// Asks the person holding the phone to prove it is them (Face ID, fingerprint or PIN) before
// "Allow once". The phone app's gate sets how; elsewhere it always says yes.
let confirmer: () => Promise<boolean> = async () => true;

export const setConfirmer = (f: () => Promise<boolean>) => {
  confirmer = f;
};

export const confirmPresence = () => confirmer();
