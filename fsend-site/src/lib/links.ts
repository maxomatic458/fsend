export const SITE_URL = "https://fsend.sh";

/** The code of a pasted share link, `<site>/receive#<code>`, or `input` as it is. */
export const codeOf = (input: string): string => input.slice(input.lastIndexOf("#") + 1).trim();

export const GITHUB_URL = "https://github.com/maxomatic458/fsend";

export const MDN_WEBRTC = "https://developer.mozilla.org/en-US/docs/Web/API/WebRTC_API";
export const MDN_FS_API = "https://developer.mozilla.org/en-US/docs/Web/API/File_System_API";
