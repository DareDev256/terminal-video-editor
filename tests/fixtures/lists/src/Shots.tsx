import React from 'react';
import {AbsoluteFill, Sequence} from 'remotion';

const Open: React.FC = () => <h1>Good evening</h1>;
const Middle: React.FC = () => <p>In between</p>;
const Close: React.FC = () => <h1>Good night</h1>;

const SHOTS: {id: string; Show: React.FC; len: number}[] = [
  {id: 'open', Show: Open, len: 40},
  {id: 'middle', Show: Middle, len: 60},
  {id: 'close', Show: Close, len: 50},
];
export const TOTAL = SHOTS.reduce((a, s) => a + s.len, 0);

export const Shots: React.FC = () => {
  let from = 0;
  return (
    <AbsoluteFill>
      {SHOTS.map((s) => {
        const at = from;
        from += s.len;
        return (
          <Sequence key={s.id} from={at} durationInFrames={s.len} name={s.id}>
            <s.Show />
          </Sequence>
        );
      })}
    </AbsoluteFill>
  );
};
