// One of several images: it shows its number and boots the image that the pins choose.
module top(input go, input s0, input s1, output n0, output n1);
  parameter NUMBER = 0;
  assign {n1, n0} = NUMBER;
  SB_WARMBOOT boot (.BOOT(go), .S0(s0), .S1(s1));
endmodule
