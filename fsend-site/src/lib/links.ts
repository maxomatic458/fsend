import { CODE_LENGTH, SERVED_CODE_LENGTH } from "./proto";

export const SITE_URL = "https://fsend.sh";
export const GITHUB_URL = "https://github.com/maxomatic458/fsend";
export const MDN_WEBRTC = "https://developer.mozilla.org/en-US/docs/Web/API/WebRTC_API";

/** The code of a pasted share link, `<site>/receive#<code>`, or `input` as it is. */
export const codeOf = (input: string): string => input.slice(input.lastIndexOf("#") + 1).trim();

/** Whether `code` has the length of a one-time or a served code. */
export const isFullCode = (code: string): boolean =>
    code.length === CODE_LENGTH || code.length === SERVED_CODE_LENGTH;
