import React from 'react';
import {AbsoluteFill, Sequence} from 'remotion';

type K = 'A' | 'B' | 'C';
const ORDER: K[] = ['A', 'B', 'C'];
const DUR: Record<K, number> = {A: 50, B: 40, C: 60};
const OV = 10;
const START = {} as Record<K, number>;
let acc = 0;
ORDER.forEach((k) => {
  START[k] = acc;
  acc += DUR[k];
});
export const KEYS_TOTAL = acc;
const PARTS: Record<K, React.FC> = {A: () => <p>First part</p>, B: () => <p>Second part</p>, C: () => <p>Third part</p>};

export const Keys: React.FC = () => (
  <AbsoluteFill>
    {ORDER.map((k, i) => {
      const Part = PARTS[k];
      const first = i === 0;
      return (
        <Sequence key={k} from={first ? 0 : START[k] - OV} durationInFrames={first ? DUR[k] : DUR[k] + OV}>
          <Part />
        </Sequence>
      );
    })}
  </AbsoluteFill>
);
