import React from 'react';

export default function Title({text, sub = 'always the same'}: {text: string; sub?: string}) {
  return (
    <div style={{color: '#fff'}}>
      {text}
      <small>Shared words</small>
    </div>
  );
}
