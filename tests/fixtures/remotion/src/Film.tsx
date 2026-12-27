import React from 'react';
import {AbsoluteFill, Audio, Sequence, staticFile, Video} from 'remotion';
import Title from './parts/Title';
import * as T from './times';
import {b, LONG} from './times';

const Background: React.FC = () => <div style={{background: '#123'}} />;

type Clip = {src: string; from: number};

const Shot = ({clips}: {clips: Clip[]}) => {
  return (
    <AbsoluteFill>
      {clips.map((c) => (
        <Sequence key={c.src} from={c.from}>
          <Video src={staticFile(`takes/${c.src}.mp4`)} />
        </Sequence>
      ))}
      <p>Fish &amp; chips</p>
    </AbsoluteFill>
  );
};

export const Film: React.FC = () => (
  <AbsoluteFill>
    <Background />
    <Sequence durationInFrames={b(1)} name="Opening">
      <Title text="Hello there" />
    </Sequence>
    <Sequence from={b(1)} durationInFrames={T.AT.shot.dur}>
      <Shot clips={[{src: 'a', from: 0}]} />
      <Sequence from={30} layout="none">
        <Title text="It's here" />
      </Sequence>
    </Sequence>
    {/* the last one */}
    <Sequence from={LONG - 60} name="Goodbye">
      <Title text="Bye now" />
    </Sequence>
    <Audio src={staticFile('tone.wav')} volume={0.5} />
  </AbsoluteFill>
);
