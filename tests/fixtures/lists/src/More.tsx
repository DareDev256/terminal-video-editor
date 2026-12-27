import React from 'react';
import {AbsoluteFill, Sequence, useCurrentFrame} from 'remotion';
import {CameraMotionBlur} from '@remotion/motion-blur';
import talk from '../public/data/talk.json';

const FPS = 30;

export const Talk: React.FC = () => (
  <AbsoluteFill>
    {talk.scenes.map((s) => (
      <Sequence key={s.id} from={Math.round(s.start * FPS)} durationInFrames={Math.round((s.end - s.start) * FPS)}>
        <h1>{s.title}</h1>
      </Sequence>
    ))}
  </AbsoluteFill>
);

// Every part counts from the start of the film.
const PARTS = [
  {id: 'in', from: 0, to: 30},
  {id: 'on', from: 30, to: 60},
  {id: 'out', from: 60, to: 90},
];
const Hand: React.FC<{from: number}> = ({from}) => {
  const f = useCurrentFrame() + from;
  return <p style={{rotate: `${f * 4}deg`}}>|</p>;
};
export const Clock: React.FC = () => (
  <>
    {PARTS.map((p) => (
      <Sequence key={p.id} from={p.from} durationInFrames={p.to - p.from} name={p.id}><Hand from={p.from} /></Sequence>
    ))}
  </>
);

const T = {cold: [0, 1], title: [1, 3], end: [3, 4]};
export const REEL = T.end[1] * FPS;
const Seq: React.FC<{t: number[]; children: React.ReactNode}> = ({t, children}) => (
  <Sequence from={t[0] * FPS} durationInFrames={(t[1] - t[0]) * FPS} layout="none">{children}</Sequence>
);
export const Reel: React.FC = () => (
  <AbsoluteFill>
    <Seq t={T.cold}><p>Cold open</p></Seq>
    <Seq t={T.title}><h1>The title</h1></Seq>
    <Seq t={T.end}><p>The end</p></Seq>
  </AbsoluteFill>
);

const Parts: React.FC = () => (
  <AbsoluteFill>
    <Sequence from={0} durationInFrames={40}><p>Left</p></Sequence>
    <Sequence from={40} durationInFrames={50}><p>Right</p></Sequence>
  </AbsoluteFill>
);
export const Soft: React.FC<{blur: boolean}> = ({blur}) => {
  const f = useCurrentFrame();
  return blur && f > 2 ? <CameraMotionBlur samples={4}><Parts /></CameraMotionBlur> : <Parts />;
};

// The same list twice: the cards, and a bar under them.
const CARDS = [{n: 'x', len: 40}, {n: 'y', len: 60}];
export const Pushed: React.FC = () => {
  const out: React.ReactNode[] = [];
  let at = 0;
  for (const c of CARDS) {
    out.push(<Sequence key={c.n} from={at} durationInFrames={c.len}><b>{c.n}</b></Sequence>);
    at += c.len;
  }
  return <>{out}</>;
};

// Named parts, shown in the order they are written.
const ACTS = {start: 30, middle: 20, finish: 50};
export const Acts: React.FC = () => {
  let at = 0;
  return (
    <>
      {Object.entries(ACTS).map(([name, len]) => {
        const from = at;
        at += len;
        return <Sequence key={name} from={from} durationInFrames={len} name={name}><i>{name}</i></Sequence>;
      })}
    </>
  );
};

// A blur on every cut, by the same table the scenes stand in.
const [A, B, C] = [30, 40, 30];
const AT = {a: 0, b: 30, c: 30 + 40};
const CUTS = [[AT.b - 4, AT.b + 4], [AT.c - 4, AT.c + 4]];
const Row: React.FC = () => (
  <AbsoluteFill>
    <Sequence durationInFrames={A}><Clip title="one" /></Sequence>
    <Sequence from={AT.b} durationInFrames={B}><Clip title="two" /></Sequence>
    <Sequence from={AT.c} durationInFrames={C}><Clip title="three" /></Sequence>
  </AbsoluteFill>
);
const Clip: React.FC<{title: string}> = ({title}) => <b>{title}</b>;
export const Cuts: React.FC = () => {
  const f = useCurrentFrame();
  const soft = CUTS.some(([from, to]) => f >= from && f < to);
  return soft ? <CameraMotionBlur samples={4}><Row /></CameraMotionBlur> : <Row />;
};
