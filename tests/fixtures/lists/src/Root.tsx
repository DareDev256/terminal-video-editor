import React from 'react';
import {Composition} from 'remotion';
import {Tuples, tupleTotal} from './Tuples';
import {Shots, TOTAL} from './Shots';
import {Keys, KEYS_TOTAL} from './Keys';
import {Acts, Clock, Cuts, Pushed, Reel, REEL, Soft, Talk} from './More';

const AT_END = 100;
const size = {fps: 30, width: 64, height: 36};

export const Root: React.FC = () => (
  <>
    <Composition id="Tuples" component={Tuples} durationInFrames={tupleTotal} {...size} />
    <Composition id="Shots" component={Shots} durationInFrames={TOTAL} {...size} />
    <Composition id="Keys" component={Keys} durationInFrames={KEYS_TOTAL} {...size} />
    <Composition id="Talk" component={Talk} durationInFrames={5 * 30} {...size} />
    <Composition id="Clock" component={Clock} durationInFrames={90} {...size} />
    <Composition id="Reel" component={Reel} durationInFrames={REEL} {...size} />
    <Composition id="Soft" component={Soft} durationInFrames={90} {...size} defaultProps={{blur: true}} />
    <Composition id="Acts" component={Acts} durationInFrames={100} {...size} />
    <Composition id="Cuts" component={Cuts} durationInFrames={AT_END} {...size} />
    <Composition id="Pushed" component={Pushed} durationInFrames={100} {...size} />
  </>
);
