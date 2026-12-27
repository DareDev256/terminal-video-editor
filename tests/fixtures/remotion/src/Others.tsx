import React from 'react';
import {Sequence, Series} from 'remotion';
import {linearTiming, TransitionSeries} from '@remotion/transitions';
import {fade} from '@remotion/transitions/fade';
import Title from './parts/Title';
import {LIST} from './times';

export const Chain: React.FC = () => {
  return (
    <Series>
      <Series.Sequence durationInFrames={40} name="A">
        <Title text="First one" />
      </Series.Sequence>
      <Series.Sequence durationInFrames={50} name="B">
        <Title text="Second one" />
      </Series.Sequence>
      <Series.Sequence durationInFrames={30} name="C">
        <Title text="Third one" />
      </Series.Sequence>
    </Series>
  );
};

export const Crossed: React.FC = () => (
  <TransitionSeries>
    <TransitionSeries.Sequence durationInFrames={60} name="A">
      <Title text="First one" />
    </TransitionSeries.Sequence>
    <TransitionSeries.Transition presentation={fade()} timing={linearTiming({durationInFrames: 10})} />
    <TransitionSeries.Sequence durationInFrames={50} name="B">
      <Title text="Second one" />
    </TransitionSeries.Sequence>
  </TransitionSeries>
);

export const Listed: React.FC = () => (
  <Series>
    {LIST.map((x, i) => (
      <Series.Sequence key={x.id} durationInFrames={x.dur} name={`Part ${i + 1}`}>
        <Title text="Same for all" />
      </Series.Sequence>
    ))}
  </Series>
);

export const Moody: React.FC = () => (
  <>
    <Sequence from={Math.floor(Math.random() * 20)} durationInFrames={30}>
      <Title text="Some time" />
    </Sequence>
  </>
);
