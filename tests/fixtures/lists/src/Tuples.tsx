import React from 'react';
import {AbsoluteFill, OffthreadVideo, Sequence, staticFile, useCurrentFrame, interpolate} from 'remotion';

const FPS = 30;
const W = 1.2;
// seconds, clip, start in the clip, zoom
type Shot = [number, string, number, number];
const SHOTS: Shot[] = [
  [2, 'a', 0, W], [1.5, 'b', 1, W],
  [1, 'a', 2, 1], // the turn
  [2.5, 'b', 0, 1.1],
];
const frames = (s: Shot) => Math.round(s[0] * FPS);
export const tupleTotal = SHOTS.reduce((n, s) => n + frames(s), 0);

const Panel: React.FC<{s: Shot; len: number}> = ({s, len}) => {
  const f = useCurrentFrame();
  const zoom = interpolate(f, [0, len], [1, s[3]]);
  return (
    <AbsoluteFill style={{transform: `scale(${zoom})`}}>
      <OffthreadVideo src={staticFile(`takes/${s[1]}.mp4`)} trimBefore={Math.round(s[2] * FPS)} muted />
    </AbsoluteFill>
  );
};

export const Tuples: React.FC = () => {
  let at = 0;
  return (
    <AbsoluteFill>
      {SHOTS.map((s, i) => {
        const len = frames(s);
        const from = at;
        at += len;
        return <Sequence key={i} from={from} durationInFrames={len}><Panel s={s} len={len} /></Sequence>;
      })}
    </AbsoluteFill>
  );
};
