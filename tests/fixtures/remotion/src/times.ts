export const FPS = 30;
// A bar is two seconds.
export const b = (bars: number, extra = 0) => Math.round(bars * 2 * FPS + extra);
export const AT = {shot: {dur: b(1, 30)}} as const;
export const LONG = b(1) + AT.shot.dur + 60;
export const LIST = [{id: 'one', dur: 30}, {id: 'two', dur: 50}];
