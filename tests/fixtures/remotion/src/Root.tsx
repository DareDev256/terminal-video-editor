import React from 'react';
import {Composition, Folder} from 'remotion';
import {Film} from './Film';
import {Chain, Crossed, Listed, Moody} from './Others';
import {FPS, LONG} from './times';

const size = {width: 64, height: 36};

export const Root: React.FC = () => (
  <>
    <Composition id="Film" component={Film} durationInFrames={LONG} fps={FPS} width={size.width} height={size.height} />
    <Folder name="Others">
      <Composition id="Chain" component={Chain} durationInFrames={120} fps={30} width={64} height={36} />
      <Composition id="Crossed" component={Crossed} durationInFrames={100} fps={30} width={64} height={36} />
      <Composition id="Listed" component={Listed} durationInFrames={80} fps={30} width={64} height={36} />
      <Composition id="Moody" component={Moody} durationInFrames={80} fps={30} width={64} height={36} />
      <Composition id="Made" component={Chain} durationInFrames={120} fps={30} width={64} height={36} calculateMetadata={() => ({durationInFrames: 120})} />
    </Folder>
  </>
);
